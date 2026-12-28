//! `rsb install <hash>` and `rsb uninstall <id>`: the only writers of
//! installed looks and of `<config>\installed.json`.
//!
//! Every write holds `<config>\installed.lock`. Install lists the files with
//! no approvals, writes them, then adds the approvals; uninstall takes the
//! approvals back, deletes the files, then the entry. A step that fails leaves
//! files that get nothing: a marked file is listed with no approvals, or not
//! listed at all.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rsb_core::contract::{ErrorCode, FileHash, FromRef, Op, Reply, Request, SettingsError, Source, Target, Verb, Zone};
use rsb_core::installed::{self, LookEntry, MANIFEST_FILE, Manifest, WidgetEntry};
use rsb_core::look::Look;
use rsb_core::paths::MAX_SOURCE_BYTES;
use serde_json::{Value, json};

use crate::cfgwrite::{check_folder, win};
use crate::settings::Ctx;
use crate::settings::backend::{Backend, PresetInstalled};
use crate::settings::real::Real;

/// How long an install or a remove waits for another one to finish.
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// A look with the same id is installed already.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub title: String,
    /// Equal to the checked copy's hash when this is the same file again.
    pub hash: String,
    /// The user changed some of its files since.
    pub edited: bool,
}

/// What `install` takes from the copy `--check` saved: the look laid out as
/// it installs, and the items each widget asks for.
#[derive(Clone, Debug)]
struct Checked {
    id: String,
    title: String,
    author: String,
    hash: String,
    /// Installed path (`presets/<id>.toml`, `widgets/<author lower>/<name>.luau`)
    /// to the look's text, without the marker.
    files: BTreeMap<String, String>,
    /// Widget ref to its items: (item id, blocked).
    items: BTreeMap<String, Vec<(String, bool)>>,
}

/// `rsb install <hash>`: installs the copy `--check` saved under `hash`.
/// `approve` holds (widget ref, item id) pairs.
pub fn install(config: &Path, log: &Path, hash: &str, approve: &[(String, String)], developer: bool) -> Reply {
    let look = check_folder(config).and_then(|()| checked(hash));
    look.and_then(|look| install_checked(config, log, &look, approve, developer)).into()
}

/// The copy `--check` saved under `hash`, laid out as it installs.
fn checked(hash: &str) -> Result<Checked, SettingsError> {
    let (look, perms) = crate::look_check::load_saved(hash)?;
    let items = crate::look_check::items(&look, &perms, &crate::paths::path_env())
        .into_iter()
        .map(|w| (w.widget, w.items.into_iter().map(|i| (i.id, i.blocked.is_some())).collect()))
        .collect();
    Ok(Checked {
        files: look.installed_files().into_iter().map(|(rel, text)| (rel, text.to_string())).collect(),
        hash: hash.to_string(),
        id: look.id,
        title: look.title,
        author: look.author,
        items,
    })
}

/// `install` from a look already read.
fn install_checked(
    config: &Path,
    log: &Path,
    look: &Checked,
    approve: &[(String, String)],
    developer: bool,
) -> Result<Value, SettingsError> {
    let widgets = approvals(look, approve, developer)?;
    let _lock = take_lock(config)?;
    let mut manifest = read_manifest(config)?;
    let rels: Vec<&str> = look.files.keys().map(String::as_str).collect();
    state_in(config, &manifest, &look.id, &look.author, &rels)?;
    let old = manifest.looks.get(&look.id).cloned();

    let marked: Vec<(&str, Vec<u8>)> =
        look.files.iter().map(|(rel, text)| (rel.as_str(), installed::mark(rel, text.as_bytes()))).collect();
    let mut files: BTreeMap<String, FileHash> =
        marked.iter().map(|(rel, bytes)| (rel.to_string(), FileHash::of(bytes))).collect();
    // Files the installed version has and this one drops stay listed until they are deleted.
    let was = old.iter().flat_map(|old| &old.files);
    let dropped: BTreeMap<String, FileHash> =
        was.filter(|(rel, _)| !files.contains_key(*rel)).map(|(rel, h)| (rel.clone(), *h)).collect();
    files.extend(dropped.clone());
    if !dropped.is_empty() {
        change(config, log, bar_changes(config, &look.id, &dropped)?)?;
    }
    let preset = files.contains_key(&format!("presets/{}.toml", look.id));
    let (title, author, hash) = (look.title.clone(), look.author.clone(), look.hash.clone());
    // Nothing is approved yet: until its file is replaced, the old version's code runs under this entry.
    let entry = LookEntry { title, author, hash, files, widgets: BTreeMap::new() };
    manifest.looks.insert(look.id.clone(), entry);
    write_manifest(config, &manifest)?;

    // Widgets first, so the preset never names one that is not there yet.
    let (widget_files, rest): (Vec<_>, Vec<_>) = marked.iter().partition(|(rel, _)| rel.starts_with("widgets/"));
    for (rel, bytes) in widget_files.into_iter().chain(rest) {
        let path = path_of(config, rel);
        // The manifest change restarts every widget, so equal bytes need no write.
        let there = |path: &Path, bytes: &[u8]| fs::read(path).is_ok_and(|b| b == bytes);
        if there(&path, bytes) {
            continue;
        }
        if let Err(e) = write_file(&path, bytes) {
            if let Some(mut old) = old {
                // What is on disk is the old version, but for the files already replaced.
                for (rel, bytes) in &marked {
                    let now = FileHash::of(bytes);
                    if there(&path_of(config, rel), bytes) && old.files.insert(rel.to_string(), now) != Some(now) {
                        // Part of another file now, so not the look that was checked.
                        old.hash.clear();
                    }
                }
                old.widgets.clear();
                manifest.looks.insert(look.id.clone(), old);
            } else {
                // Without its preset no page shows the look, so nobody could remove what is there.
                for rel in &rels {
                    remove(config, &look.id, &look.author, rel);
                }
                manifest.looks.remove(&look.id);
            }
            write_manifest(config, &manifest)?;
            return Err(write_failed(format!("{} could not be written: {e}", shown(rel))));
        }
    }

    let entry = manifest.looks.get_mut(&look.id).expect("inserted above");
    entry.widgets = widgets;
    let mut removed = Vec::new();
    for rel in dropped.into_keys() {
        match remove(config, &look.id, &look.author, &rel) {
            // Still marked and listed, so it gets nothing; Remove deletes it later.
            Removal::Failed(e) => log::warn!("{}: {e}; it stays listed until the look is removed", shown(&rel)),
            Removal::Deleted => {
                entry.files.remove(&rel);
                removed.push(rel);
            }
            _ => {
                entry.files.remove(&rel);
            }
        }
    }
    write_manifest(config, &manifest)?;

    Ok(json!({
        "kind": "look_installed",
        "id": look.id,
        "preset": preset.then_some(&look.id),
        "files": look.files.keys().collect::<Vec<_>>(),
        "removed": removed,
    }))
}

/// Each widget's approvals (by lower-case ref) from `--approve <ref>=<item>`:
/// only items the check listed, and blocked ones only in developer mode.
fn approvals(
    look: &Checked,
    approve: &[(String, String)],
    developer: bool,
) -> Result<BTreeMap<String, WidgetEntry>, SettingsError> {
    let mut out: BTreeMap<String, WidgetEntry> =
        look.items.keys().map(|r| (r.to_lowercase(), WidgetEntry::default())).collect();
    for (r, id) in approve {
        let Some((_, blocked)) = look.items.get(r).and_then(|items| items.iter().find(|(i, _)| i == id)) else {
            return Err(SettingsError::new(ErrorCode::BadValue, format!("{r} does not ask for {id}"))
                .with_next("approve only items rsb install --check listed"));
        };
        if *blocked && !developer {
            return Err(SettingsError::new(
                ErrorCode::BadValue,
                format!("{r}: {id} is blocked; only developer mode can allow it"),
            )
            .with_next("leave the item out, or pass --developer"));
        }
        let w = out.entry(r.to_lowercase()).or_default();
        w.approved.insert(id.clone());
        if *blocked {
            w.developer.insert(id.clone());
        }
    }
    Ok(out)
}

/// `rsb uninstall <id> [--force]`. Without `force`, a look whose files the
/// user changed is left as it is.
pub fn uninstall(config: &Path, log: &Path, id: &str, force: bool) -> Reply {
    check_folder(config).and_then(|()| uninstall_inner(config, log, id, force)).into()
}

fn uninstall_inner(config: &Path, log: &Path, id: &str, force: bool) -> Result<Value, SettingsError> {
    let _lock = take_lock(config)?;
    let mut manifest = read_manifest(config)?;
    let Some(entry) = manifest.looks.get(id).cloned() else {
        return Err(SettingsError::new(ErrorCode::NotInstalled, format!("no look called {id} is installed"))
            .with_next("rsb settings presets lists the installed looks"));
    };
    if !force && edited(config, &entry, false) {
        return Err(SettingsError::new(ErrorCode::FileChanged, "You changed some of its files.")
            .with_next("to remove it anyway, pass --force"));
    }
    let ops = bar_changes(config, id, &entry.files)?;
    let preset_reset = matches!(ops.last(), Some(Op::Unset { .. }));
    change(config, log, ops)?;
    // Before the first file goes: what is left of it is allowed nothing, and is not the look that was checked.
    let now = manifest.looks.get_mut(id).expect("read above");
    now.hash.clear();
    now.widgets.clear();
    write_manifest(config, &manifest)?;
    let (widgets, presets): (Vec<&String>, Vec<&String>) = entry.files.keys().partition(|r| r.starts_with("widgets/"));
    let (mut deleted, mut yours, mut skipped, mut failed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut left = BTreeMap::new();
    for rel in widgets.into_iter().chain(presets) {
        // While a widget is left the preset stays, so its card can still offer Remove.
        if !failed.is_empty() && rel.starts_with("presets/") {
            left.insert(rel.clone(), entry.files[rel]);
            continue;
        }
        match remove(config, id, &entry.author, rel) {
            Removal::Deleted => deleted.push(rel.clone()),
            Removal::Gone => {}
            Removal::Yours => yours.push(shown(rel)),
            Removal::Skipped => skipped.push(shown(rel)),
            Removal::Failed(e) => {
                failed.push(format!("{}: {e}", shown(rel)));
                left.insert(rel.clone(), entry.files[rel]);
            }
        }
    }
    if !failed.is_empty() {
        // What would not delete stays listed.
        manifest.looks.get_mut(id).expect("read above").files = left;
        write_manifest(config, &manifest)?;
        return Err(write_failed(format!("could not delete {}", failed.join("; ")))
            .with_next("close what holds the file, then remove the look again"));
    }
    manifest.looks.remove(id);
    write_manifest(config, &manifest)?;
    let naming = still_naming(config, &deleted);
    let mut out = json!({"kind": "look_removed", "id": id, "files": deleted, "preset_reset": preset_reset});
    let mut said = Vec::new();
    if !yours.is_empty() {
        said.push(format!("Kept your own {}.", yours.join(", ")));
    }
    if !skipped.is_empty() {
        said.push(format!("Left {} alone: the look did not install it.", skipped.join(", ")));
    }
    if !naming.is_empty() {
        said.push(format!("Its widgets are still named in {}.", naming.join(", ")));
    }
    if !said.is_empty() {
        out["message"] = json!(said.join(" "));
    }
    Ok(out)
}

/// Whether the look is installed already, or a `look_conflict` refusal
/// when installing it would take a file that is not its own.
pub fn state(config: &Path, look: &Look) -> Result<Option<Installed>, SettingsError> {
    let files = look.installed_files();
    let files: Vec<&str> = files.keys().map(String::as_str).collect();
    state_in(config, &read_manifest(config)?, &look.id, &look.author, &files)
}

/// The conflict rules: no file is shared between looks, a file the user
/// made their own (its marker deleted) is never replaced, and where the
/// look writes, a file no look lists is the user's unless it has its
/// marker (then it is left over from a lost manifest).
fn state_in(
    config: &Path,
    manifest: &Manifest,
    id: &str,
    author: &str,
    files: &[&str],
) -> Result<Option<Installed>, SettingsError> {
    let conflict = |m: String| Err(SettingsError::new(ErrorCode::LookConflict, m));
    // `ann-lee-bar` is a good id for `ann` and for `ann-lee`.
    if let Some(l) = manifest.looks.get(id).filter(|l| !l.author.eq_ignore_ascii_case(author)) {
        let (title, by) = (&l.title, &l.author);
        return conflict(format!("{title} by {by} is installed under the same name. Remove it first."));
    }
    for rel in files {
        match manifest.owner(rel) {
            Some(other) if other != id => {
                let title = &manifest.looks[other].title;
                return conflict(format!("{} belongs to {title}. Remove {title} first.", shown(rel)));
            }
            Some(_) if own(config, rel)? => {
                return conflict(format!("You made {} your own. Move it, then update.", shown(rel)));
            }
            _ => {}
        }
    }
    let folder = format!("widgets/{}", author.to_ascii_lowercase());
    for entry in fs::read_dir(path_of(config, &folder)).into_iter().flatten().flatten() {
        let path = entry.path();
        // Anything else (desktop.ini, notes) can never be a widget; a folder can hold one.
        let ext = path.extension().unwrap_or_default();
        if !(path.is_dir() || ext.eq_ignore_ascii_case("luau") || ext.eq_ignore_ascii_case("svg")) {
            continue;
        }
        let rel = format!("{folder}/{}", entry.file_name().to_string_lossy());
        if manifest.owner(&rel).is_none() && own(config, &rel)? {
            return conflict(format!("{} is your own. Move it to another folder, then install.", shown(&rel)));
        }
    }
    for ext in ["toml", "css"] {
        let rel = format!("presets/{id}.{ext}");
        if manifest.owner(&rel).is_none() && own(config, &rel)? {
            return conflict(format!("You already have your own preset called {id}."));
        }
    }
    Ok(manifest.looks.get(id).map(|l| Installed {
        title: l.title.clone(),
        hash: l.hash.clone(),
        edited: edited(config, l, false),
    }))
}

/// Whether any of the look's files changed or went since it was installed;
/// `unread` for one that cannot be read now (locked, over the size limit).
fn edited(config: &Path, look: &LookEntry, unread: bool) -> bool {
    look.files.iter().any(|(rel, hash)| {
        let now = crate::cfgload::read_bytes_capped_hashed(&path_of(config, rel), MAX_SOURCE_BYTES);
        now.map_or(unread, |read| read.map(|(_, h)| h) != Some(*hash))
    })
}

/// `settings presets`' `installed` field for preset `name`: the look that
/// lists its `.toml`.
pub(crate) fn installed_view(config: &Path, manifest: &Manifest, name: &str) -> Option<PresetInstalled> {
    let look = &manifest.looks[manifest.owner(&format!("presets/{name}.toml"))?];
    let env = crate::paths::path_env();
    let ids: BTreeSet<&String> = look.widgets.values().flat_map(|w| &w.approved).collect();
    let allowed = ids.into_iter().map(|id| rsb_core::permissions::item(id.clone(), &env).text).collect();
    let verified = crate::look_check::verified(&look.hash) && !edited(config, look, true);
    Some(PresetInstalled { author: look.author.clone(), verified, edited: edited(config, look, false), allowed })
}

/// The title of the installed look in use, when its preset sets options for
/// the built-in `widget`: they do not reach a copy of the user's own.
pub(crate) fn options_lost(config: &Path, widget: &str) -> Option<String> {
    let used = crate::cfgload::build(config, None, rsb_core::config::DEFAULT_PRESET).config?;
    let preset = format!("presets/{}.toml", used.preset);
    let manifest = read_manifest(config).ok()?;
    let look = &manifest.looks[manifest.owner(&preset)?];
    let set = used.widgets.iter().any(|(name, options)| {
        name.split('#').next() == Some(widget) && options.values.values().any(|v| *v.pos.file == *preset)
    });
    set.then(|| look.title.clone())
}

/// `<config>\installed.json`; no file is an empty manifest.
pub(crate) fn read_manifest(config: &Path) -> Result<Manifest, SettingsError> {
    match crate::cfgload::read_capped(&config.join(MANIFEST_FILE), MAX_SOURCE_BYTES) {
        Ok(Some(text)) => installed::load(&text).map_err(|e| SettingsError::new(ErrorCode::FileBroken, e)),
        Ok(None) => Ok(Manifest::default()),
        Err(e) => Err(write_failed(format!("installed.json could not be read: {e}")).with_next("try again")),
    }
}

fn write_failed(message: String) -> SettingsError {
    SettingsError::new(ErrorCode::WriteFailed, message)
}

/// Takes `<config>\installed.lock`, waiting up to `LOCK_WAIT`. The lock is
/// held until the returned file closes.
fn take_lock(config: &Path) -> Result<File, SettingsError> {
    let failed = |e: std::io::Error| write_failed(format!("installed.lock could not be opened: {e}"));
    fs::create_dir_all(config).map_err(failed)?;
    let start = Instant::now();
    loop {
        match win::open_lock(&config.join("installed.lock")) {
            Ok(file) => return Ok(file),
            // Held by another process, or being deleted as it closes.
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                if start.elapsed() >= LOCK_WAIT {
                    return Err(SettingsError::new(ErrorCode::Busy, "another install or remove is running")
                        .with_next("wait for it to finish, then try again"));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(failed(e)),
        }
    }
}

fn write_manifest(config: &Path, manifest: &Manifest) -> Result<(), SettingsError> {
    let text = serde_json::to_vec_pretty(manifest).map_err(|e| write_failed(e.to_string()))?;
    crate::preview::write_atomically(&config.join(MANIFEST_FILE), &text)
        .map_err(|e| write_failed(format!("installed.json could not be written: {e}")))
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    crate::preview::write_atomically(path, bytes)
}

fn path_of(config: &Path, rel: &str) -> PathBuf {
    config.join(rel.replace('/', "\\"))
}

/// A path as the user sees it: `widgets\page011\nowplaying.luau`.
fn shown(rel: &str) -> String {
    rel.replace('/', "\\")
}

/// None: no file. Some(true): it has its marker, so it is install's. A
/// folder is the user's.
fn marked(path: &Path) -> Result<Option<bool>, String> {
    if path.is_dir() {
        return Ok(Some(false));
    }
    let read = crate::cfgload::read_bytes_capped(path, MAX_SOURCE_BYTES)?;
    Ok(read.map(|bytes| installed::has_marker(&String::from_utf8_lossy(&bytes))))
}

/// Whether `rel` is there and the user's own.
fn own(config: &Path, rel: &str) -> Result<bool, SettingsError> {
    let m = marked(&path_of(config, rel));
    m.map(|m| m == Some(false)).map_err(|e| write_failed(format!("{} could not be read: {e}", shown(rel))))
}

enum Removal {
    Deleted,
    Gone,
    /// Its marker was deleted: the user's now.
    Yours,
    /// Not a path the look could have installed (a tampered manifest).
    Skipped,
    Failed(String),
}

/// Deletes a listed file of look `id`, if it is still install's.
fn remove(config: &Path, id: &str, author: &str, rel: &str) -> Removal {
    if !installed::deletable(id, author, rel) {
        return Removal::Skipped;
    }
    let path = path_of(config, rel);
    match marked(&path) {
        Ok(None) => Removal::Gone,
        Ok(Some(false)) => Removal::Yours,
        Ok(Some(true)) => match fs::remove_file(&path) {
            Ok(()) => {
                // The author's folder goes with its last file; a folder with anything in it stays.
                if let Some(dir) = path.parent().filter(|_| rel.starts_with("widgets/")) {
                    let _ = fs::remove_dir(dir);
                }
                Removal::Deleted
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Removal::Gone,
            Err(e) => Removal::Failed(e.to_string()),
        },
        Err(e) => Removal::Failed(e),
    }
}

/// What `bar.toml` must stop naming before `files` of the look `id` go: its
/// widgets in the user's own zones, then its preset. A file the user made
/// their own stays, so its name does too. An `Err` when `bar.toml` does not
/// parse: what it names is not known.
fn bar_changes(config: &Path, id: &str, files: &BTreeMap<String, FileHash>) -> Result<Vec<Op>, SettingsError> {
    let loaded = Real.load(config, false);
    if let Some(e) = loaded.bar_error {
        return Err(SettingsError::new(ErrorCode::FileBroken, format!("{}: {}", e.at, e.message))
            .with_next("fix that line, then try again"));
    }
    let Some(sources) = loaded.sources else { return Ok(Vec::new()) };
    let goes = |rel: &str| files.contains_key(rel) && marked(&path_of(config, rel)) != Ok(Some(false));
    let mut ops = Vec::new();
    for bar in &sources.bars {
        for (zone, items) in [(Zone::Left, &bar.left), (Zone::Center, &bar.center), (Zone::Right, &bar.right)] {
            if items.source != Source::User {
                continue;
            }
            // From the end, so the places still to come stay right.
            for (i, item) in items.value.iter().enumerate().rev() {
                if goes(&format!("widgets/{}.luau", item.widget.name)) {
                    let at = Target { bar: bar.name.value.clone(), zone, index: Some(i as i32) };
                    ops.push(Op::Remove { widget: item.widget.to_string(), from: Some(FromRef::At(at)) });
                }
            }
        }
    }
    if sources.preset.value == id && goes(&format!("presets/{id}.toml")) {
        ops.push(Op::Unset { key: "preset".into() });
    }
    Ok(ops)
}

/// The user's own files that still name a widget in `deleted`: an options
/// table in `bar.toml`, another preset. The bar shows an error for each.
fn still_naming(config: &Path, deleted: &[String]) -> Vec<String> {
    let gone: Vec<&str> =
        deleted.iter().filter_map(|rel| rel.strip_prefix("widgets/")?.strip_suffix(".luau")).collect();
    let presets = crate::assets::user_presets(config).into_iter().map(|p| format!("presets/{p}.toml"));
    std::iter::once("bar.toml".to_string())
        .chain(presets)
        .filter(|rel| {
            let text = crate::cfgload::read_capped(&path_of(config, rel), MAX_SOURCE_BYTES).ok().flatten();
            let names = |t: &str, w: &str| t.contains(&format!("\"{w}\"")) || t.contains(&format!("\"{w}#"));
            text.is_some_and(|t| gone.iter().any(|w| names(&t, w)))
        })
        .map(|rel| shown(&rel))
        .collect()
}

/// One settings change, as `rsb settings` makes it; none for no `changes`.
fn change(config: &Path, log: &Path, changes: Vec<Op>) -> Result<(), SettingsError> {
    if changes.is_empty() {
        return Ok(());
    }
    let request = Request { verb: Some(Verb::Change), changes, ..Request::default() };
    match crate::settings::serve(request, &Ctx::cli(config.to_path_buf(), log.to_path_buf(), true)) {
        Reply::Ok(_) => Ok(()),
        Reply::Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;
    use crate::testutil::TempDir;

    const PRESET: &str = "[about]\ntitle = \"Studio\"\n\n[[bar]]\nheight = 30\n";
    const NP: &str = "return 1\n";
    const GRAPH: &str = "return 2\n";

    /// A look by Page011 whose every widget asks for `read:media` and
    /// `read:window`, and for `exec:cmd`, which is blocked.
    fn look(id: &str, title: &str, files: &[(&str, &str)]) -> Checked {
        let files: BTreeMap<String, String> = files.iter().map(|(r, t)| (r.to_string(), t.to_string())).collect();
        let items = files
            .keys()
            .filter_map(|r| r.strip_prefix("widgets/")?.strip_suffix(".luau"))
            .map(|r| {
                (
                    r.to_string(),
                    vec![("read:media".into(), false), ("read:window".into(), false), ("exec:cmd".into(), true)],
                )
            })
            .collect();
        Checked {
            id: id.into(),
            title: title.into(),
            author: "Page011".into(),
            hash: format!("{id}{files:?}"),
            files,
            items,
        }
    }

    fn studio() -> Checked {
        look(
            "page011-studio",
            "Studio",
            &[
                ("presets/page011-studio.toml", PRESET),
                ("presets/page011-studio.css", "bar { color: red; }\n"),
                ("widgets/page011/np.luau", NP),
                ("widgets/page011/graph.luau", GRAPH),
            ],
        )
    }

    /// Studio with `np` changed and `graph` dropped.
    fn studio_2() -> Checked {
        look(
            "page011-studio",
            "Studio",
            &[("presets/page011-studio.toml", PRESET), ("widgets/page011/np.luau", "return 10\n")],
        )
    }

    fn put(dir: &Path, look: &Checked, approve: &[(&str, &str)]) -> Result<Value, SettingsError> {
        put_with(dir, look, approve, false)
    }

    fn put_with(dir: &Path, look: &Checked, approve: &[(&str, &str)], developer: bool) -> Result<Value, SettingsError> {
        let approve: Vec<(String, String)> = approve.iter().map(|(r, i)| (r.to_string(), i.to_string())).collect();
        install_checked(dir, &dir.join("logs"), look, &approve, developer)
    }

    fn removing(dir: &Path, id: &str) -> Result<Value, SettingsError> {
        uninstall_inner(dir, &dir.join("logs"), id, false)
    }

    fn manifest(dir: &Path) -> Manifest {
        read_manifest(dir).unwrap()
    }

    fn text(dir: &Path, rel: &str) -> String {
        fs::read_to_string(path_of(dir, rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|i| i.to_string()).collect()
    }

    fn code(r: Result<Value, SettingsError>) -> (ErrorCode, String) {
        let e = r.expect_err("refused");
        (e.code, e.message)
    }

    /// Opens a file so that it cannot be replaced or deleted while held.
    fn hold(dir: &Path, rel: &str) -> File {
        fs::OpenOptions::new().read(true).share_mode(1 | 2).open(path_of(dir, rel)).unwrap()
    }

    /// Opens a file so that nobody else can read it either.
    fn lock_out(dir: &Path, rel: &str) -> File {
        fs::OpenOptions::new().read(true).share_mode(0).open(path_of(dir, rel)).unwrap()
    }

    #[test]
    fn install_marks_every_file_in_its_comment_form() {
        let dir = TempDir::new("install-marks");
        let mut l = studio();
        l.files.insert("widgets/page011/icon.svg".into(), "<svg/>".into());
        let out = put(dir.path(), &l, &[("page011/np", "read:media")]).unwrap();
        assert_eq!(out["kind"], "look_installed");
        assert_eq!(out["preset"], "page011-studio");
        assert_eq!(out["files"].as_array().unwrap().len(), 5);
        let m = manifest(dir.path());
        let entry = &m.looks["page011-studio"];
        for (rel, original) in &l.files {
            let on_disk = fs::read(path_of(dir.path(), rel)).unwrap();
            assert_eq!(on_disk, installed::mark(rel, original.as_bytes()), "{rel}");
            assert!(installed::has_marker(&String::from_utf8_lossy(&on_disk)), "{rel}");
            assert_eq!(entry.files[rel], FileHash::of(&on_disk), "the hash of the bytes as written: {rel}");
        }
        assert!(text(dir.path(), "widgets/page011/np.luau").ends_with(&format!("{}\n", installed::MARKER)));
        assert!(text(dir.path(), "presets/page011-studio.toml").ends_with("# rsblook: installed by Astur Settings.\n"));
        assert!(
            text(dir.path(), "widgets/page011/icon.svg").ends_with("<!-- rsblook: installed by Astur Settings. -->\n")
        );
        assert_eq!((entry.title.as_str(), entry.author.as_str()), ("Studio", "Page011"));
        assert_eq!(entry.hash, l.hash);
        assert_eq!(entry.widgets["page011/np"].approved, ids(&["read:media"]));
        assert_eq!(entry.widgets["page011/graph"].approved, ids(&[]), "nothing approved is nothing granted");
        let w = m.widget("widgets/page011/np.luau").unwrap();
        assert_eq!((w.look.as_str(), w.approved), ("page011-studio", ids(&["read:media"])));
    }

    #[test]
    fn a_failed_update_leaves_the_old_widget_with_nothing_approved() {
        let dir = TempDir::new("install-order");
        let np = "widgets/page011/np.luau";
        put(dir.path(), &studio(), &[("page011/np", "read:media")]).unwrap();
        let approve = [("page011/np", "read:media"), ("page011/np", "read:window")];
        // np cannot be replaced, so the old code stays.
        let held = hold(dir.path(), np);
        assert_eq!(code(put(dir.path(), &studio_2(), &approve)).0, ErrorCode::WriteFailed);
        drop(held);
        let old = text(dir.path(), np);
        assert!(old.starts_with(NP) && installed::is_marked(&old));
        assert_eq!(manifest(dir.path()).widget(np).unwrap().approved, ids(&[]), "still listed");
        // It is the old version, which nobody edited.
        let entry = &manifest(dir.path()).looks["page011-studio"];
        assert_eq!((entry.hash.clone(), edited(dir.path(), entry, false)), (studio().hash, false));
        assert_eq!(entry.files.len(), 4);
        // Installing again finishes the job.
        put(dir.path(), &studio_2(), &approve).unwrap();
        assert!(text(dir.path(), np).starts_with("return 10\n"));
        assert_eq!(manifest(dir.path()).widget(np).unwrap().approved, ids(&["read:media", "read:window"]));
    }

    #[test]
    fn half_an_update_is_no_longer_the_look_that_was_checked() {
        let dir = TempDir::new("install-half");
        put(dir.path(), &studio(), &[]).unwrap();
        let css = "presets/page011-studio.css";
        let files = [("presets/page011-studio.toml", PRESET), (css, "bar { color: blue; }\n")];
        let theirs =
            look("page011-studio", "Studio", &[files[0], files[1], ("widgets/page011/np.luau", "return 10\n")]);
        // Their widget goes in, then the sheet cannot be replaced.
        let held = hold(dir.path(), css);
        assert_eq!(code(put(dir.path(), &theirs, &[])).0, ErrorCode::WriteFailed);
        drop(held);
        assert!(text(dir.path(), "widgets/page011/np.luau").starts_with("return 10\n"));
        assert_eq!(manifest(dir.path()).looks["page011-studio"].hash, "", "never verified");
    }

    #[test]
    fn a_file_too_big_to_read_is_not_known_to_be_ours() {
        let dir = TempDir::new("install-big");
        put(dir.path(), &studio(), &[]).unwrap();
        let css = path_of(dir.path(), "presets/page011-studio.css");
        fs::write(css, vec![b' '; MAX_SOURCE_BYTES + 1]).unwrap();
        let entry = &manifest(dir.path()).looks["page011-studio"];
        assert!(!edited(dir.path(), entry, false), "Remove still works");
        assert!(edited(dir.path(), entry, true), "never verified");
    }

    #[test]
    fn a_failed_first_install_leaves_nothing_behind() {
        let dir = TempDir::new("install-fresh");
        // A file where the presets folder goes: the widgets are written, the preset cannot be.
        fs::write(dir.path().join("presets"), "").unwrap();
        assert_eq!(code(put(dir.path(), &studio(), &[])).0, ErrorCode::WriteFailed);
        assert!(manifest(dir.path()).looks.is_empty());
        assert!(!path_of(dir.path(), "widgets/page011/np.luau").exists());
    }

    #[test]
    fn install_refuses_an_item_it_does_not_declare() {
        let dir = TempDir::new("install-undeclared");
        for (r, id) in [("page011/np", "read:wifi"), ("page011/nope", "read:media"), ("page011/NP", "read:media")] {
            let (c, message) = code(put(dir.path(), &studio(), &[(r, id)]));
            assert_eq!(c, ErrorCode::BadValue, "{r}={id}");
            assert!(message.contains(id), "{message}");
        }
        assert!(!dir.path().join(MANIFEST_FILE).exists() && !dir.path().join("widgets").exists(), "nothing written");
    }

    #[test]
    fn install_refuses_blocked_items_without_developer() {
        let dir = TempDir::new("install-blocked");
        let (c, message) =
            code(put(dir.path(), &studio(), &[("page011/np", "read:media"), ("page011/np", "exec:cmd")]));
        assert_eq!(c, ErrorCode::BadValue);
        assert!(message.contains("exec:cmd") && message.contains("developer mode"), "{message}");
        assert!(!dir.path().join(MANIFEST_FILE).exists(), "nothing written");
    }

    #[test]
    fn install_with_developer_records_the_items() {
        let dir = TempDir::new("install-developer");
        let approve = [("page011/np", "exec:cmd"), ("page011/np", "read:media"), ("page011/np", "exec:cmd")];
        put_with(dir.path(), &studio(), &approve, true).unwrap();
        let m = manifest(dir.path());
        let w = &m.looks["page011-studio"].widgets["page011/np"];
        assert_eq!(w.developer, ids(&["exec:cmd"]), "only the blocked item");
        assert_eq!(w.approved, ids(&["exec:cmd", "read:media"]));
        assert_eq!(m.widget("widgets/page011/np.luau").unwrap().developer, w.developer);
        // Developer mode on, nothing blocked ticked: no developer items.
        put_with(dir.path(), &studio(), &[("page011/np", "read:media")], true).unwrap();
        assert!(manifest(dir.path()).looks["page011-studio"].widgets["page011/np"].developer.is_empty());
    }

    #[test]
    fn install_refuses_own_files_in_the_author_folder() {
        for (own, named) in [("mine.luau", "mine.luau"), ("icon.SVG", "icon.SVG"), ("np/init.luau", "np")] {
            let dir = TempDir::new("install-own");
            write_file(&path_of(dir.path(), &format!("widgets/page011/{own}")), b"return 1\n").unwrap();
            let (c, message) = code(put(dir.path(), &studio(), &[]));
            assert_eq!(c, ErrorCode::LookConflict, "{own}");
            assert_eq!(
                message,
                format!("widgets\\page011\\{named} is your own. Move it to another folder, then install.")
            );
            assert!(!dir.path().join(MANIFEST_FILE).exists(), "{own}: nothing written");
        }
        // What can never be a widget is in nobody's way.
        let dir = TempDir::new("install-stray");
        write_file(&path_of(dir.path(), "widgets/page011/desktop.ini"), b"[x]\n").unwrap();
        put(dir.path(), &studio(), &[]).unwrap();
    }

    #[test]
    fn an_author_cannot_take_over_anothers_look_of_the_same_id() {
        let dir = TempDir::new("install-other-author");
        let by = |author: &str| Checked { author: author.into(), ..look("ann-lee-bar", "Lee Bar", &[]) };
        put(dir.path(), &by("Ann-Lee"), &[]).unwrap();
        let refused = code(put(dir.path(), &by("Ann"), &[]));
        assert_eq!(
            refused,
            (ErrorCode::LookConflict, "Lee Bar by Ann-Lee is installed under the same name. Remove it first.".into())
        );
        put(dir.path(), &by("ann-lee"), &[]).unwrap();
    }

    #[test]
    fn a_locked_file_is_not_taken_for_the_users() {
        let dir = TempDir::new("install-locked");
        let np = "widgets/page011/np.luau";
        put(dir.path(), &studio(), &[]).unwrap();
        let held = lock_out(dir.path(), np);
        let checked = state_in(dir.path(), &manifest(dir.path()), "page011-studio", "Page011", &[np]).unwrap_err();
        assert!(checked.message.starts_with("widgets\\page011\\np.luau could not be read: "), "{}", checked.message);
        assert_eq!(code(removing(dir.path(), "page011-studio")).0, ErrorCode::WriteFailed);
        drop(held);
        assert_eq!(manifest(dir.path()).owner(np), Some("page011-studio"), "still listed");
    }

    #[test]
    fn install_refuses_an_own_preset_with_the_same_id() {
        for ext in ["toml", "css"] {
            let dir = TempDir::new("install-own-preset");
            fs::create_dir_all(dir.path().join("presets")).unwrap();
            fs::write(dir.path().join("presets").join(format!("page011-studio.{ext}")), "# mine\n").unwrap();
            let (c, message) = code(put(dir.path(), &studio(), &[]));
            assert_eq!(c, ErrorCode::LookConflict);
            assert_eq!(message, "You already have your own preset called page011-studio.");
            assert_eq!(text(dir.path(), &format!("presets/page011-studio.{ext}")), "# mine\n", "left alone");
        }
    }

    fn focus(np: &str) -> Checked {
        look("page011-focus", "Focus", &[("presets/page011-focus.toml", PRESET), ("widgets/page011/np.luau", np)])
    }

    #[test]
    fn install_refuses_another_looks_different_file() {
        let dir = TempDir::new("install-other-different");
        put(dir.path(), &studio(), &[]).unwrap();
        let (c, message) = code(put(dir.path(), &focus("return 99\n"), &[]));
        assert_eq!(c, ErrorCode::LookConflict);
        assert_eq!(message, "widgets\\page011\\np.luau belongs to Studio. Remove Studio first.");
        assert!(text(dir.path(), "widgets/page011/np.luau").starts_with(NP));
        assert!(!manifest(dir.path()).looks.contains_key("page011-focus"));
    }

    #[test]
    fn install_refuses_another_looks_identical_file() {
        let dir = TempDir::new("install-other-same");
        put(dir.path(), &studio(), &[]).unwrap();
        let (c, message) = code(put(dir.path(), &focus(NP), &[]));
        assert_eq!(c, ErrorCode::LookConflict, "no file is shared, identical bytes included");
        assert!(message.contains("belongs to Studio"), "{message}");
        // Another look of the same author with files of its own installs beside it.
        let own = look("page011-focus", "Focus", &[("widgets/page011/clock2.luau", NP)]);
        put(dir.path(), &own, &[]).unwrap();
        assert_eq!(manifest(dir.path()).looks.len(), 2);
    }

    #[test]
    fn reinstall_after_a_lost_manifest_replaces_marked_orphans() {
        let dir = TempDir::new("install-lost");
        put(dir.path(), &studio(), &[]).unwrap();
        fs::remove_file(dir.path().join(MANIFEST_FILE)).unwrap();
        // Marked, listed by no look: each gets nothing until the look is installed again.
        assert_eq!(manifest(dir.path()).widget("widgets/page011/np.luau"), None);
        let mut again = studio();
        again.files.insert("widgets/page011/np.luau".into(), "return 5\n".into());
        put(dir.path(), &again, &[("page011/np", "read:media")]).unwrap();
        assert!(text(dir.path(), "widgets/page011/np.luau").starts_with("return 5\n"));
        let m = manifest(dir.path());
        assert_eq!(m.looks["page011-studio"].files.len(), 4);
        assert_eq!(m.widget("widgets/page011/np.luau").unwrap().approved, ids(&["read:media"]));
    }

    /// Takes the marker line out of an installed file: the user made it their own.
    fn make_own(dir: &Path, rel: &str) {
        let t = text(dir, rel);
        let own: String = t.lines().filter(|l| !installed::has_marker(l)).map(|l| format!("{l}\n")).collect();
        fs::write(path_of(dir, rel), own).unwrap();
    }

    #[test]
    fn an_unmarked_file_in_the_author_folder_still_conflicts() {
        let dir = TempDir::new("install-lost-own");
        put(dir.path(), &studio(), &[]).unwrap();
        fs::remove_file(dir.path().join(MANIFEST_FILE)).unwrap();
        make_own(dir.path(), "widgets/page011/graph.luau");
        let (c, message) = code(put(dir.path(), &studio(), &[]));
        assert_eq!(c, ErrorCode::LookConflict);
        assert!(message.starts_with("widgets\\page011\\graph.luau is your own."), "{message}");
        assert_eq!(text(dir.path(), "widgets/page011/graph.luau"), GRAPH, "left alone");
    }

    #[test]
    fn update_refuses_a_file_made_your_own() {
        for rel in ["widgets/page011/np.luau", "presets/page011-studio.toml"] {
            let dir = TempDir::new("install-update-own");
            put(dir.path(), &studio(), &[]).unwrap();
            make_own(dir.path(), rel);
            let mine = text(dir.path(), rel);
            let (c, message) = code(put(dir.path(), &studio_2(), &[]));
            assert_eq!(c, ErrorCode::LookConflict);
            assert_eq!(message, format!("You made {} your own. Move it, then update.", shown(rel)));
            assert_eq!(text(dir.path(), rel), mine);
            assert_eq!(manifest(dir.path()).looks["page011-studio"].hash, studio().hash, "not updated");
        }
        // An edit that keeps the marker is replaced.
        let dir = TempDir::new("install-update-edited");
        put(dir.path(), &studio(), &[]).unwrap();
        let edited = format!("-- mine\n{}", text(dir.path(), "widgets/page011/np.luau"));
        fs::write(path_of(dir.path(), "widgets/page011/np.luau"), edited).unwrap();
        put(dir.path(), &studio_2(), &[]).unwrap();
        assert!(text(dir.path(), "widgets/page011/np.luau").starts_with("return 10\n"));
    }

    #[test]
    fn install_update_removes_dropped_files() {
        let dir = TempDir::new("install-update");
        put(dir.path(), &studio(), &[("page011/graph", "read:media")]).unwrap();
        // The user made the dropped sheet their own: it stays on disk and leaves the entry.
        make_own(dir.path(), "presets/page011-studio.css");
        let out = put(dir.path(), &studio_2(), &[]).unwrap();
        assert_eq!(out["removed"], json!(["widgets/page011/graph.luau"]));
        assert!(!path_of(dir.path(), "widgets/page011/graph.luau").exists());
        assert!(path_of(dir.path(), "presets/page011-studio.css").exists());
        let m = manifest(dir.path());
        let entry = &m.looks["page011-studio"];
        assert_eq!(entry.files.keys().collect::<Vec<_>>(), ["presets/page011-studio.toml", "widgets/page011/np.luau"]);
        assert!(!entry.widgets.contains_key("page011/graph"));
    }

    #[test]
    fn an_update_takes_a_dropped_widget_off_the_users_bar() {
        let dir = TempDir::new("install-update-bar");
        let bar = |right: &str| format!("config_version = 1\n\n[[bar]]\nright = [{right}]\n");
        fs::write(dir.path().join("bar.toml"), bar("\"page011/graph\", \"page011/np\", \"clock\"")).unwrap();
        put(dir.path(), &studio(), &[]).unwrap();
        put(dir.path(), &studio_2(), &[]).unwrap();
        assert_eq!(text(dir.path(), "bar.toml"), bar("\"page011/np\", \"clock\""));
        // A bar.toml that does not parse may name one too: nothing is written.
        put(dir.path(), &studio(), &[]).unwrap();
        fs::write(dir.path().join("bar.toml"), "config_version = 1\n[[bar]\n").unwrap();
        for refused in [put(dir.path(), &studio_2(), &[]), removing(dir.path(), "page011-studio")] {
            let (c, message) = code(refused);
            assert!(c == ErrorCode::FileBroken && message.starts_with("bar.toml:2:"), "{message}");
        }
        assert_eq!(manifest(dir.path()).looks["page011-studio"].hash, studio().hash);
        assert!(path_of(dir.path(), "widgets/page011/graph.luau").exists());
    }

    #[test]
    fn uninstall_says_what_still_names_its_widgets() {
        let dir = TempDir::new("uninstall-named");
        put(dir.path(), &studio(), &[]).unwrap();
        let bar = "config_version = 1\n\n[widget.\"page011/np\"]\nx = 1\n";
        fs::write(dir.path().join("bar.toml"), bar).unwrap();
        fs::write(path_of(dir.path(), "presets/mine.toml"), "[[bar]]\nleft = [\"page011/graph#two\"]\n").unwrap();
        fs::write(path_of(dir.path(), "presets/other.toml"), "[[bar]]\nleft = [\"page011/np2\"]\n").unwrap();
        let out = removing(dir.path(), "page011-studio").unwrap();
        assert_eq!(out["message"], "Its widgets are still named in bar.toml, presets\\mine.toml.");
        assert!(!dir.path().join("widgets/page011").exists(), "no empty folder is left");
    }

    #[test]
    fn a_copy_of_a_built_in_loses_the_options_of_the_look_in_use() {
        let dir = TempDir::new("install-options-lost");
        let mut l = studio();
        let preset = format!("{PRESET}right = [\"volume\", \"battery\"]\n\n[widget.\"volume#a\"]\nformat = \"x\"\n");
        l.files.insert("presets/page011-studio.toml".into(), preset);
        put(dir.path(), &l, &[]).unwrap();
        assert_eq!(options_lost(dir.path(), "volume"), None, "not in use");
        fs::write(dir.path().join("bar.toml"), "config_version = 1\npreset = \"page011-studio\"\n").unwrap();
        assert_eq!(options_lost(dir.path(), "volume").as_deref(), Some("Studio"));
        assert_eq!(options_lost(dir.path(), "battery"), None, "the look sets none for it");
    }

    #[test]
    fn a_dropped_file_that_will_not_delete_stays_listed() {
        let dir = TempDir::new("install-update-held");
        put(dir.path(), &studio(), &[("page011/graph", "read:media")]).unwrap();
        let held = hold(dir.path(), "widgets/page011/graph.luau");
        let out = put(dir.path(), &studio_2(), &[]).unwrap();
        assert_eq!(out["removed"], json!(["presets/page011-studio.css"]), "the sheet went, the held widget did not");
        let m = manifest(dir.path());
        assert!(m.looks["page011-studio"].files.contains_key("widgets/page011/graph.luau"));
        // Still listed and marked, with no approvals.
        let w = m.widget("widgets/page011/graph.luau").unwrap();
        assert_eq!((w.look.as_str(), w.approved), ("page011-studio", ids(&[])));
        drop(held);
        // Remove deletes it later.
        let out = removing(dir.path(), "page011-studio").unwrap();
        assert!(out["files"].as_array().unwrap().contains(&json!("widgets/page011/graph.luau")));
        assert!(!path_of(dir.path(), "widgets/page011/graph.luau").exists());
    }

    #[test]
    fn install_and_uninstall_wait_for_the_lock() {
        let dir = TempDir::new("install-race");
        let other = Checked { author: "Other".into(), ..look("other-bar", "Bar", &[("widgets/other/x.luau", NP)]) };
        put(dir.path(), &other, &[]).unwrap();
        let lock = take_lock(dir.path()).unwrap();
        std::thread::scope(|s| {
            let a = s.spawn(|| put(dir.path(), &studio(), &[]));
            let b = s.spawn(|| removing(dir.path(), "other-bar"));
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(manifest(dir.path()).looks.keys().collect::<Vec<_>>(), ["other-bar"], "both wait");
            drop(lock);
            a.join().unwrap().unwrap();
            b.join().unwrap().unwrap();
        });
        assert_eq!(manifest(dir.path()).looks.keys().collect::<Vec<_>>(), ["page011-studio"]);
        assert!(!dir.path().join("installed.lock").exists());
    }

    #[test]
    fn only_a_config_folder_is_written() {
        let dir = TempDir::new("install-elsewhere");
        fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        for reply in [
            install(dir.path(), dir.path(), "sha256:x", &[], false),
            uninstall(dir.path(), dir.path(), "page011-studio", false),
        ] {
            let Reply::Err(e) = reply else { panic!("written") };
            assert!(e.message.ends_with("is not an RSB config folder"), "{}", e.message);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn install_refuses_a_manifest_it_cannot_read() {
        let dir = TempDir::new("install-damaged");
        fs::write(dir.path().join(MANIFEST_FILE), "{").unwrap();
        assert_eq!(code(put(dir.path(), &studio(), &[])).0, ErrorCode::FileBroken);
        assert!(!dir.path().join("widgets").exists(), "nothing written");
        assert_eq!(code(removing(dir.path(), "page011-studio")).0, ErrorCode::FileBroken);
        // The bar's view: an error for every marked file.
        let store = crate::assets::Store { config_dir: dir.path().to_path_buf() };
        let e = rsb_script::SourceStore::installed(&store, "widgets/page011/np.luau").unwrap_err();
        assert!(e.contains("installed.json is damaged ("), "{e}");
        // One that is only locked is not one to delete.
        fs::write(dir.path().join(MANIFEST_FILE), r#"{"version":1,"looks":{}}"#).unwrap();
        let _held = lock_out(dir.path(), MANIFEST_FILE);
        let (c, message) = code(put(dir.path(), &studio(), &[]));
        assert_eq!(c, ErrorCode::WriteFailed);
        assert!(message.starts_with("installed.json could not be read: "), "{message}");
    }

    #[test]
    fn the_bar_reads_installed_widgets_from_the_manifest() {
        let dir = TempDir::new("install-store");
        let store = crate::assets::Store { config_dir: dir.path().to_path_buf() };
        let installed = |rel: &str| rsb_script::SourceStore::installed(&store, rel).unwrap();
        assert_eq!(installed("widgets/page011/np.luau"), None, "no manifest");
        put(dir.path(), &studio(), &[("page011/np", "read:window")]).unwrap();
        let w = installed("widgets/Page011/np.luau").unwrap();
        assert_eq!((w.look.as_str(), w.approved), ("page011-studio", ids(&["read:window"])));
        assert_eq!(installed("widgets/page011/mine.luau"), None);
    }

    #[test]
    fn a_file_that_will_not_delete_stays_listed_on_uninstall() {
        let dir = TempDir::new("uninstall");
        put(dir.path(), &studio(), &[("page011/np", "read:media")]).unwrap();
        let held = hold(dir.path(), "widgets/page011/np.luau");
        let (c, message) = code(removing(dir.path(), "page011-studio"));
        assert_eq!(c, ErrorCode::WriteFailed);
        assert!(message.contains("widgets\\page011\\np.luau"), "{message}");
        drop(held);
        // The other widget went. The preset stays, so the look can still be seen and removed.
        let m = manifest(dir.path());
        let left = ["presets/page011-studio.css", "presets/page011-studio.toml", "widgets/page011/np.luau"];
        assert_eq!(m.looks["page011-studio"].files.keys().collect::<Vec<_>>(), left);
        assert!(path_of(dir.path(), "presets/page011-studio.toml").exists());
        assert_eq!(m.widget("widgets/page011/np.luau").unwrap().approved, ids(&[]), "it gets nothing any more");
        assert_eq!(m.looks["page011-studio"].hash, "", "part of a look is not the one that was checked");
        let out = removing(dir.path(), "page011-studio").unwrap();
        assert_eq!(out["kind"], "look_removed");
        assert_eq!(out["files"].as_array().unwrap().len(), 3);
        assert_eq!(out["preset_reset"], false);
        assert!(out.get("message").is_none());
        assert!(manifest(dir.path()).looks.is_empty());
        assert!(!path_of(dir.path(), "widgets/page011/np.luau").exists());
    }

    #[test]
    fn uninstall_deletes_nothing_while_the_approvals_stay() {
        let dir = TempDir::new("uninstall-manifest-held");
        put(dir.path(), &studio(), &[("page011/np", "read:media")]).unwrap();
        let held = hold(dir.path(), MANIFEST_FILE);
        assert_eq!(code(removing(dir.path(), "page011-studio")).0, ErrorCode::WriteFailed);
        drop(held);
        for rel in manifest(dir.path()).looks["page011-studio"].files.keys() {
            assert!(path_of(dir.path(), rel).exists(), "{rel}");
        }
        removing(dir.path(), "page011-studio").unwrap();
    }

    #[test]
    fn uninstall_needs_force_after_a_change_and_keeps_a_file_made_your_own() {
        let dir = TempDir::new("uninstall-own");
        put(dir.path(), &studio(), &[]).unwrap();
        make_own(dir.path(), "presets/page011-studio.css");
        let refused = code(removing(dir.path(), "page011-studio"));
        assert_eq!(refused, (ErrorCode::FileChanged, "You changed some of its files.".into()));
        assert!(path_of(dir.path(), "widgets/page011/np.luau").exists(), "nothing went");
        let out = uninstall_inner(dir.path(), dir.path(), "page011-studio", true).unwrap();
        assert_eq!(out["files"].as_array().unwrap().len(), 3);
        assert_eq!(out["message"], "Kept your own presets\\page011-studio.css.");
        assert!(path_of(dir.path(), "presets/page011-studio.css").exists());
        assert!(manifest(dir.path()).looks.is_empty());
    }

    #[test]
    fn uninstall_takes_the_look_out_of_bar_toml() {
        let dir = TempDir::new("uninstall-preset");
        let bar = "config_version = 1\npreset = \"page011-studio\"\n\n[[bar]]\nleft = [\"page011/np\", \"clock\", \"page011/np#two\"]\nright = [\"cpu\", \"page011/graph\"]\n";
        fs::write(dir.path().join("bar.toml"), bar).unwrap();
        put(dir.path(), &studio(), &[]).unwrap();
        // A widget the user made their own stays, on the bar too.
        make_own(dir.path(), "widgets/page011/graph.luau");
        let out = uninstall_inner(dir.path(), &dir.path().join("logs"), "page011-studio", true).unwrap();
        assert_eq!(out["preset_reset"], true);
        let want = "config_version = 1\n\n[[bar]]\nleft = [\"clock\"]\nright = [\"cpu\", \"page011/graph\"]\n";
        assert_eq!(text(dir.path(), "bar.toml"), want);
    }

    #[test]
    fn uninstall_keeps_the_bar_on_a_preset_made_your_own() {
        let dir = TempDir::new("uninstall-own-preset");
        let bar = "config_version = 1\npreset = \"page011-studio\"\n";
        fs::write(dir.path().join("bar.toml"), bar).unwrap();
        put(dir.path(), &studio(), &[]).unwrap();
        make_own(dir.path(), "presets/page011-studio.toml");
        let out = uninstall_inner(dir.path(), &dir.path().join("logs"), "page011-studio", true).unwrap();
        assert_eq!(out["preset_reset"], false);
        assert_eq!(text(dir.path(), "bar.toml"), bar);
    }

    #[test]
    fn uninstall_never_deletes_outside_the_look() {
        let dir = TempDir::new("uninstall-outside");
        put(dir.path(), &studio(), &[]).unwrap();
        let outside = ["bar.toml", "widgets/other/x.luau", "presets/page011-other.toml", "widgets/page011/sub/x.luau"];
        let mut m = manifest(dir.path());
        for rel in outside {
            let marked = installed::mark(rel, b"# mine");
            write_file(&path_of(dir.path(), rel), &marked).unwrap();
            m.looks.get_mut("page011-studio").unwrap().files.insert(rel.into(), FileHash::of(&marked));
        }
        write_manifest(dir.path(), &m).unwrap();
        let out = removing(dir.path(), "page011-studio").unwrap();
        for rel in outside {
            assert!(path_of(dir.path(), rel).exists(), "{rel}");
            assert!(out["message"].as_str().unwrap().contains(&shown(rel)), "{rel}");
        }
        assert_eq!(out["files"].as_array().unwrap().len(), 4, "the look's own files went");
        assert!(manifest(dir.path()).looks.is_empty());
    }

    #[test]
    fn uninstall_refuses_an_unknown_id() {
        let dir = TempDir::new("uninstall-unknown");
        assert_eq!(code(removing(dir.path(), "page011-studio")).0, ErrorCode::NotInstalled);
        put(dir.path(), &studio(), &[]).unwrap();
        let Reply::Err(e) = uninstall(dir.path(), dir.path(), "page011-focus", false) else { panic!("removed") };
        assert_eq!((e.code, e.exit_code()), (ErrorCode::NotInstalled, 2));
        assert_eq!(manifest(dir.path()).looks.len(), 1);
    }

    #[test]
    fn presets_reply_marks_installed_and_edited_looks() {
        let dir = TempDir::new("install-presets");
        let mut l = studio();
        l.items.get_mut("page011/graph").unwrap().push((r#"exec:["tasklist","/v"]"#.into(), false));
        let approve = [
            ("page011/np", "read:media"),
            ("page011/graph", "read:media"),
            ("page011/graph", r#"exec:["tasklist","/v"]"#),
        ];
        put(dir.path(), &l, &approve).unwrap();
        let presets = || {
            let ctx = Ctx::cli(dir.path().to_path_buf(), dir.path().join("logs"), true);
            let request = Request { verb: Some(Verb::Presets), ..Request::default() };
            let Reply::Ok(v) = crate::settings::serve(request, &ctx) else { panic!("presets refused") };
            let list = v["presets"].as_array().unwrap().clone();
            let find = |name: &str| list.iter().find(|p| p["name"] == name).unwrap().clone();
            (find("page011-studio"), find("default"))
        };
        let (ours, default) = presets();
        assert_eq!(ours["source"], "user");
        assert_eq!(
            ours["installed"],
            json!({"author": "Page011", "verified": false, "edited": false, "allowed": ["Run tasklist /v", "See what's playing"]})
        );
        assert_eq!(default["installed"], Value::Null);
        // An edit that keeps the marker, and a file that went, both count.
        let np = path_of(dir.path(), "widgets/page011/np.luau");
        fs::write(&np, format!("-- mine\n{}", fs::read_to_string(&np).unwrap())).unwrap();
        assert_eq!(presets().0["installed"]["edited"], true);
        put(dir.path(), &studio(), &[]).unwrap();
        assert_eq!(presets().0["installed"]["edited"], false);
        fs::remove_file(path_of(dir.path(), "widgets/page011/graph.luau")).unwrap();
        assert_eq!(presets().0["installed"]["edited"], true);
    }
}
