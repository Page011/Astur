//! `rsb install --check <file.rsblook>`: validate a shared look, keep a copy
//! of the bytes it read, and say what the look asks for. Its Luau runs only
//! in `rsb look-sandbox`, a Low-integrity child.
//!
//! The parent does only pure work on the file (parse, validate, Windows
//! Security, Mark of the Web), then saves the bytes under `<looks>\<hex>\`,
//! a folder a Low process cannot change, so `rsb install` installs exactly
//! what was reviewed. The child reads that copy, unpacks it under
//! `<LocalLow>\rsb\looks\<hex>-<pid>\`, describes each widget, draws the
//! previews with no I/O and prints one JSON line. The parent trusts the line
//! only for what cannot become a grant (a lying child can only make the user
//! approve less), copies the previews out, checks the copies and deletes the
//! child's folder.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rsb_core::contract::{ErrorCode, Reply, SettingsError};
use rsb_core::look::{self, Look};
use rsb_core::permissions::{Item, PathEnv, Permissions};
use serde_json::{Value, json};

use crate::args::PictureOpts;
use crate::{assets, install, paths, preview, winsec};

/// Largest `.rsblook` read.
const MAX_READ: u64 = 2 << 20;
/// The saved copy and what the check found, in `<looks>\<hex>\`.
const SOURCE: &str = "source.rsblook";
const CHECK: &str = "check.json";
/// How long the sandbox child may run, and how much it may print.
const CHILD_LIMIT: Duration = Duration::from_secs(45);
const CHILD_OUT: usize = 1 << 20;
/// Longest text kept of the child's or of a look's own words, in bytes.
const MAX_TEXT: usize = 4096;
/// Most bytes of widget names and item ids: Settings sends them back on one
/// command line, which Windows caps at 32,767 characters.
const MAX_ASKS: usize = 8_000;
/// Problems a `bad_look` message lists.
const MAX_PROBLEMS: usize = 10;
/// A folder last changed longer ago than this is left over from an earlier check.
const STALE: Duration = Duration::from_secs(60 * 60);
/// Largest preview picture copied out of the child's folder.
const MAX_PREVIEW: u64 = 16 << 20;
/// Tallest preview at scale 1, in pixels: a bar, not a screen.
const MAX_PREVIEW_HEIGHT: f32 = 256.0;

// ------------------------------------------------------------ items

/// One widget of a look and what it asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetItems {
    /// `page011/nowplaying`
    pub widget: String,
    /// `widgets/page011/nowplaying.luau`
    pub file: String,
    pub summary: String,
    pub items: Vec<Item>,
}

/// What each widget of `look` asks for, from its declared permissions
/// (`perms`, by widget ref; one not listed asks for nothing), with the rule
/// for the whole look: when any of its widgets has a `net:` item, every
/// read, file, exec and overlay item of the look needs a tick, and every
/// `file:` item is blocked: together they could send your files out.
/// `check` and `rsb install` both use this.
pub fn items(look: &Look, perms: &BTreeMap<String, Permissions>, env: &PathEnv) -> Vec<WidgetItems> {
    let none = Permissions::default();
    let net = perms.values().any(|p| !p.net.is_empty());
    let mut out = Vec::new();
    for (widget, file, _) in look.widget_files() {
        let p = perms.get(&widget).unwrap_or(&none);
        let mut items = p.items(env);
        for i in items.iter_mut().filter(|_| net) {
            i.risky |= ["read:", "file:", "exec:"].iter().any(|k| i.id.starts_with(k)) || i.id == "overlay";
            if i.id.starts_with("file:") {
                i.blocked = i.blocked.or(Some("can send your files out"));
            }
        }
        let summary = look.widgets.get(&widget).cloned().unwrap_or_default();
        out.push(WidgetItems { widget, file: file.to_string(), summary, items });
    }
    out
}

/// Why the items cannot be listed for the person to judge: some text that may
/// not read as what it is (another script's letters, or ones that reorder the
/// line), or too many of them.
fn unlistable(widgets: &[WidgetItems]) -> Vec<String> {
    let mut out = Vec::new();
    let mut size = 0;
    for w in widgets {
        size += w.items.iter().map(|i| w.widget.len() + i.id.len()).sum::<usize>();
        if w.items.iter().any(|i| i.id.bytes().any(|b| !(b' '..=b'~').contains(&b))) {
            out.push(format!("{}: permissions may hold only plain ASCII text", w.widget));
        }
    }
    if size > MAX_ASKS {
        out.push("it asks for too many permissions".into());
    }
    out
}

// ------------------------------------------------------------ the saved copy

/// The look `--check` saved under `hash`, read again and validated again,
/// with the permissions the check found each widget declares, by ref.
/// `bad_usage` for a malformed hash, `file_changed` when the copy is gone or
/// is not those bytes.
pub fn load_saved(hash: &str) -> Result<(Look, BTreeMap<String, Permissions>), SettingsError> {
    load_saved_in(&paths::looks_dir().ok_or_else(no_looks_dir)?, hash)
}

/// `load_saved` with the folder of checked copies given.
pub fn load_saved_in(looks: &Path, hash: &str) -> Result<(Look, BTreeMap<String, Permissions>), SettingsError> {
    if !hash.strip_prefix(HASH_PREFIX).is_some_and(|h| is_hex(h, 64)) {
        let e = SettingsError::new(ErrorCode::BadUsage, format!("'{hash}' is not a hash from rsb install --check"));
        return Err(e.with_next("check the look again and pass the hash it gives"));
    }
    let dir = looks.join(folder_of(hash));
    let bytes = fs::read(dir.join(SOURCE)).map_err(|_| changed())?;
    if sha256(&bytes)? != hash {
        return Err(changed());
    }
    let check: Value =
        fs::read(dir.join(CHECK)).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(changed)?;
    let look = checked(&bytes)?;
    let mut permissions = BTreeMap::new();
    for (widget, _, _) in look.widget_files() {
        let declared = check["widgets"].get(widget.as_str()).ok_or_else(changed)?;
        let p = Permissions::from_value(&rsb_core::value::Value::from_json(declared)).map_err(|_| changed())?;
        permissions.insert(widget, p);
    }
    Ok((look, permissions))
}

fn changed() -> SettingsError {
    SettingsError::new(ErrorCode::FileChanged, "the checked copy of this look is gone or has changed")
        .with_next("Open the look again")
}

fn no_looks_dir() -> SettingsError {
    SettingsError::new(ErrorCode::WriteFailed, "the folder for checked looks could not be found")
}

const HASH_PREFIX: &str = "sha256:";

/// The Showcase looks Astur has checked, by hash. The author in a look is only
/// text anyone can type, so nothing else makes one verified. A look that
/// changes, or a new one, needs its hash here.
const VERIFIED: [&str; 4] = [
    "sha256:54eda8fb2e234b994315f998d5f81df8ee39bc884d455b37aabc6fe1021b2e58", // page011-focus
    "sha256:938ce23532601906dff964c7ef09ac149ee5b69b1408576deaa424fef1ff3eea", // page011-quiet
    "sha256:47673187547621c8f6fca1b14df3ae478f08c509173890fe21d04aad0f0ff823", // page011-statusline
    "sha256:2927edfde088a0fc63809f89237c87d0d6d7b42d4946bdc29cb4c929b8eb94b6", // page011-studio
];

/// Whether the `.rsblook` file with this hash is one Astur has checked.
pub(crate) fn verified(hash: &str) -> bool {
    VERIFIED.contains(&hash)
}

/// `sha256:<64 hex digits>` of a `.rsblook` file's bytes: what the user
/// reviewed is what installs, so nobody may be able to make a second file
/// with the same hash.
fn sha256(bytes: &[u8]) -> Result<String, SettingsError> {
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut digest = [0u8; 32];
    // SAFETY: the algorithm handle is a constant pseudo-handle; both slices outlive the call.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) }
        .ok()
        .map_err(|e| SettingsError::new(ErrorCode::Internal, format!("SHA-256 failed: {e}")))?;
    Ok(digest.iter().fold(HASH_PREFIX.to_string(), |s, b| s + &format!("{b:02x}")))
}

/// The folder a look's checked copy is kept in: its hash's first 32 digits.
fn folder_of(hash: &str) -> &str {
    &hash[HASH_PREFIX.len()..][..32]
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `<folder>-<pid>` -> the folder.
fn run_folder(run: &str) -> Option<&str> {
    let (folder, pid) = run.split_once('-')?;
    let pid_ok = (1..=10).contains(&pid.len()) && pid.bytes().all(|b| b.is_ascii_digit());
    (is_hex(folder, 32) && pid_ok).then_some(folder)
}

/// `bad_look` for `problems`. They quote a stranger's file and what its code
/// said, so the message is escaped and kept short.
fn bad_look(mut problems: Vec<String>) -> SettingsError {
    let more = match problems.len().saturating_sub(MAX_PROBLEMS) {
        0 => String::new(),
        n => format!("; and {n} more"),
    };
    problems.truncate(MAX_PROBLEMS);
    let mut text = rsb_script::escape_log(&problems.join("; "), MAX_TEXT);
    text.truncate(text.floor_char_boundary(MAX_TEXT - more.len()));
    SettingsError::new(ErrorCode::BadLook, text + &more)
}

/// The bytes as a look that passes every rule, else `bad_look`.
fn checked(bytes: &[u8]) -> Result<Look, SettingsError> {
    let text = std::str::from_utf8(bytes).map_err(|_| bad_look(vec!["the file is not UTF-8 text".into()]))?;
    let look = look::parse(text).map_err(bad_look)?;
    let problems = look::validate(&look, &assets::builtin_widget_names());
    if problems.is_empty() { Ok(look) } else { Err(bad_look(problems)) }
}

// ------------------------------------------------------------ --check

/// Where checked copies are kept (`<looks>`, medium integrity) and where
/// the child unpacks (`<LocalLow>\rsb\looks`).
struct Dirs {
    looks: PathBuf,
    low: PathBuf,
}

/// `why` may quote the child, so it is escaped and cut.
fn render_failed(why: String) -> SettingsError {
    let why = rsb_script::escape_log(&why, 400);
    SettingsError::new(ErrorCode::RenderFailed, format!("the look could not be checked: {why}"))
}

/// `rsb install --check <file>`.
pub fn check(config: &Path, file: &Path, picture: &PictureOpts) -> Reply {
    let (Some(looks), Some(local_low)) = (paths::looks_dir(), paths::local_low()) else {
        return Reply::Err(no_looks_dir());
    };
    let dirs = Dirs { looks, low: local_low.join("rsb").join("looks") };
    let detected = |rel: &str, text: &str| winsec::detected(rel, text) == Some(true);
    check_in(config, file, picture, &dirs, &detected, &|run| run_child(run, picture)).into()
}

/// Starts `rsb look-sandbox <run>` sandboxed and returns what it printed.
fn run_child(run: &str, picture: &PictureOpts) -> Result<Vec<u8>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("rsb.exe could not be found: {e}"))?;
    let theme = match picture.themes.as_slice() {
        [one] => one.name(),
        _ => "both",
    };
    let args = [
        "look-sandbox",
        run,
        "--theme",
        theme,
        "--width",
        &picture.width.to_string(),
        "--scale",
        &picture.scale.to_string(),
    ]
    .map(String::from);
    rsb_services::run_hardened(&exe, &args, CHILD_LIMIT, CHILD_OUT)
}

/// `check` with the folders, the scanner and the child given. `detected(name,
/// text)` is true for malware; `child(run)` runs the sandbox and returns its
/// stdout.
fn check_in(
    config: &Path,
    file: &Path,
    picture: &PictureOpts,
    dirs: &Dirs,
    detected: &dyn Fn(&str, &str) -> bool,
    child: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<Value, SettingsError> {
    // A plain path (no device, no stream), read once and capped.
    let text = file.to_string_lossy();
    let after_drive = if text.as_bytes().get(1) == Some(&b':') { &text[2..] } else { &text[..] };
    if crate::settings::run::is_device_path(file) || after_drive.contains(':') {
        return Err(SettingsError::new(
            ErrorCode::BadUsage,
            "open a .rsblook file by its plain path: no device name and no ':' after the drive",
        ));
    }
    let bytes = read_look(file)?;
    let downloaded = winsec::downloaded(file);
    let hash = sha256(&bytes)?;
    let look = checked(&bytes)?;
    // Windows Security, before any of the look's Luau runs anywhere.
    if let Some((rel, _)) = look.installed_files().into_iter().find(|(rel, text)| detected(rel, text)) {
        return Err(SettingsError::new(ErrorCode::LookBlocked, format!("Windows Security blocked {rel}")));
    }
    let installed = install::state(config, &look)?;
    // Old folders go; the bytes are kept where a Low process cannot reach.
    let now = SystemTime::now();
    clean_up(&dirs.looks, now, |name| is_hex(name, 32));
    clean_up_low(&dirs.low, now);
    let saved = dirs.looks.join(folder_of(&hash));
    save(&saved.join(SOURCE), &bytes)?;
    let run = format!("{}-{}", folder_of(&hash), std::process::id());
    let out = child(&run);
    let previews = copy_previews(&dirs.low.join(&run).join("previews"), &saved.join("previews"), &look.id, picture);
    if !linked(&dirs.low) {
        let _ = fs::remove_dir_all(dirs.low.join(&run));
    }
    let report = child_report(&out.map_err(render_failed)?)?;
    // What the child says each widget declares, checked here.
    let (mut declared, mut perms, mut problems) = (BTreeMap::new(), BTreeMap::new(), Vec::new());
    for (widget, _, _) in look.widget_files() {
        let Some(says) = report["widgets"].get(widget.as_str()) else {
            return Err(render_failed(format!("it did not describe {widget}")));
        };
        match Permissions::from_value(&rsb_core::value::Value::from_json(says)) {
            Ok(p) => {
                perms.insert(widget.clone(), p);
                declared.insert(widget, says.clone());
            }
            Err(e) => problems.push(format!("{widget}: {e}")),
        }
    }
    for s in report["stopped"].as_array().into_iter().flatten() {
        problems.push(s.as_str().unwrap_or("a widget uses something it does not declare").to_string());
    }
    let widgets = items(&look, &perms, &paths::path_env());
    problems.extend(unlistable(&widgets));
    if !problems.is_empty() {
        return Err(bad_look(problems));
    }
    let widgets: Vec<Value> = widgets
        .into_iter()
        .map(|w| json!({"ref": w.widget, "file": w.file, "summary": w.summary, "items": w.items}))
        .collect();
    // Always written anew: that makes the folder a fresh one, which another check's clean-up leaves alone.
    let check = saved.join(CHECK);
    preview::write_atomically(&check, json!({"widgets": declared}).to_string().as_bytes())
        .map_err(|e| save_failed(&check, e))?;
    Ok(json!({
        "kind": "look_check",
        "hash": hash,
        "id": look.id,
        "title": look.title,
        "author": look.author,
        "verified": verified(&hash),
        "description": look.description,
        "tags": look.tags,
        "downloaded": downloaded,
        "installed": installed.map(|i| json!({"same": i.hash == hash, "title": i.title, "edited": i.edited})),
        "files": look.installed_files().into_keys().collect::<Vec<_>>(),
        "widgets": widgets,
        "previews": previews,
    }))
}

/// At most 2 MiB of `file`.
fn read_look(file: &Path) -> Result<Vec<u8>, SettingsError> {
    let mut bytes = Vec::new();
    fs::File::open(file)
        .and_then(|f| f.take(MAX_READ + 1).read_to_end(&mut bytes))
        .map_err(|e| SettingsError::new(ErrorCode::BadUsage, format!("{} could not be read: {e}", file.display())))?;
    if bytes.len() as u64 > MAX_READ {
        return Err(bad_look(vec!["the file is larger than 2 MiB, so it is not a look".into()]));
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` whole, unless it already holds them (another
/// check of the same look may be reading it).
fn save(path: &Path, bytes: &[u8]) -> Result<(), SettingsError> {
    if fs::read(path).is_ok_and(|b| b == bytes) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))
        .and_then(|()| preview::write_atomically(path, bytes))
        .map_err(|e| save_failed(path, e))
}

fn save_failed(path: &Path, e: std::io::Error) -> SettingsError {
    SettingsError::new(ErrorCode::WriteFailed, format!("{} could not be saved: {e}", path.display()))
}

/// Deletes the folders in `dir` whose name `own` accepts and that last
/// changed over an hour before `now`. Anything else is left alone, and
/// `remove_dir_all` removes a link inside a folder without following it.
fn clean_up(dir: &Path, now: SystemTime, own: fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > STALE);
        if old && own(&entry.file_name().to_string_lossy()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// `clean_up` of `<LocalLow>\rsb\looks` (`low`): what a check that was ended
/// left there.
fn clean_up_low(low: &Path, now: SystemTime) {
    if !linked(low) {
        clean_up(low, now, |name| run_folder(name).is_some());
    }
}

/// Whether `<LocalLow>\rsb\looks` or its `rsb` is a link: a Low process could
/// point either somewhere else, so nothing is deleted through one.
fn linked(low: &Path) -> bool {
    is_reparse(low) || low.parent().is_some_and(is_reparse)
}

fn is_reparse(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// The child's line, every string in it cut to 4 KiB. A refusal saying the
/// look is bad stays `bad_look`; any other failure is `render_failed`.
fn child_report(out: &[u8]) -> Result<Value, SettingsError> {
    let text = String::from_utf8_lossy(out);
    match Reply::from_line(text.lines().next().unwrap_or("")) {
        Ok(Reply::Ok(mut v)) => {
            cut_strings(&mut v);
            Ok(v)
        }
        Ok(Reply::Err(e)) if e.code == ErrorCode::BadLook => Err(bad_look(vec![e.message])),
        Ok(Reply::Err(e)) => Err(render_failed(e.message)),
        Err(e) => Err(render_failed(format!("its report could not be read: {e}"))),
    }
}

fn cut_strings(v: &mut Value) {
    match v {
        Value::String(s) => s.truncate(s.floor_char_boundary(MAX_TEXT)),
        Value::Array(a) => a.iter_mut().for_each(cut_strings),
        Value::Object(o) => o.values_mut().for_each(cut_strings),
        _ => {}
    }
}

/// Copies each scheme's preview out of the child's folder `from` into `to`
/// as `<theme>-<width>.png`, and keeps a copy only when it is a whole PNG of
/// the width asked for and a bar's height. Settings decodes only these
/// copies, which a Low process cannot change.
fn copy_previews(from: &Path, to: &Path, id: &str, picture: &PictureOpts) -> Vec<Value> {
    let names: Vec<String> = fs::read_dir(from)
        .map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    let tallest = (MAX_PREVIEW_HEIGHT * picture.scale).round() as u32;
    let mut out = Vec::new();
    for theme in &picture.themes {
        // The name also holds a key over the files, so match the part before it.
        let prefix = preview::file_prefix(id, *theme, false, false, picture.width, picture.scale);
        let found: Vec<&String> = names.iter().filter(|n| n.starts_with(&prefix) && n.ends_with(".png")).collect();
        let [name] = found.as_slice() else { continue };
        let copy = to.join(format!("{}-{}.png", theme.name(), picture.width));
        let mut bytes = Vec::new();
        let read = fs::File::open(from.join(name)).and_then(|f| f.take(MAX_PREVIEW + 1).read_to_end(&mut bytes));
        if read.is_err() || bytes.len() as u64 > MAX_PREVIEW || save(&copy, &bytes).is_err() {
            continue;
        }
        match preview::png_size(&copy) {
            Some((w, h)) if w == picture.width && (1..=tallest).contains(&h) => out.push(json!({
                "theme": theme.name(),
                "path": copy.display().to_string(),
                "width": w,
                "height": h,
            })),
            _ => {
                let _ = fs::remove_file(&copy);
            }
        }
    }
    out
}

// ------------------------------------------------------------ the child

/// `rsb look-sandbox <folder>-<pid>`: describes the saved look's widgets and
/// draws its previews, then prints one JSON line for the parent. Only at
/// Low integrity, so a look's Luau never runs trusted by mistake.
pub fn sandbox(run: &str, picture: &PictureOpts) -> Reply {
    let Some(folder) = run_folder(run) else {
        return Reply::Err(SettingsError::new(
            ErrorCode::BadUsage,
            format!("'{run}' is not <32 hex digits>-<process id>"),
        ));
    };
    if !winsec::is_low_integrity() {
        return Reply::Err(SettingsError::new(
            ErrorCode::BadUsage,
            "look-sandbox runs only at Low integrity; rsb install --check starts it",
        ));
    }
    let (Some(looks), Some(local_low)) = (paths::looks_dir(), paths::local_low()) else {
        return Reply::Err(no_looks_dir());
    };
    sandbox_in(&looks, folder, &local_low.join("rsb").join("looks").join(run), picture).into()
}

/// The child's work: read the copy in `looks\<folder>` (its hash must still
/// name that folder), unpack it under `low\cfg` as install lays it out but without the
/// marker lines, describe each widget, and draw the previews into
/// `low\previews` with no I/O.
fn sandbox_in(looks: &Path, folder: &str, low: &Path, picture: &PictureOpts) -> Result<Value, SettingsError> {
    // A picture already there would be taken for one drawn now, with none of its widgets stopped.
    let _ = fs::remove_dir_all(low);
    if low.symlink_metadata().is_ok() {
        return Err(SettingsError::new(ErrorCode::WriteFailed, "its folder could not be emptied"));
    }
    let bytes = fs::read(looks.join(folder).join(SOURCE)).map_err(|_| changed())?;
    if folder_of(&sha256(&bytes)?) != folder {
        return Err(changed());
    }
    let look = checked(&bytes)?;
    let cfg = low.join("cfg");
    for (rel, text) in look.installed_files() {
        let path = cfg.join(rel.replace('/', "\\"));
        fs::create_dir_all(path.parent().unwrap_or(&cfg))
            .and_then(|_| fs::write(&path, text))
            .map_err(|e| SettingsError::new(ErrorCode::WriteFailed, format!("{rel} could not be unpacked: {e}")))?;
    }
    let mut widgets = serde_json::Map::new();
    for (widget, _, src) in look.widget_files() {
        let said = rsb_script::describe::widget(&widget, src)
            .map_err(|e| SettingsError::new(ErrorCode::BadLook, format!("{widget}: {e}")))?;
        if said["permissions"].is_null() {
            let long = "permissions take at most 64 entries a list and 200 characters each";
            return Err(SettingsError::new(ErrorCode::BadLook, format!("{widget}: {long}")));
        }
        widgets.insert(widget, said["permissions"].clone());
    }
    let opts = preview::PreviewOpts {
        config_dir: cfg,
        cache_dir: Some(low.join("previews")),
        themes: picture.themes.clone(),
        width: picture.width,
        scale: picture.scale,
        mine: false,
        zones_from_preset: false,
        no_io: true,
    };
    let mut stopped: Vec<String> =
        preview::render(std::slice::from_ref(&look.id), &opts)?.into_iter().flat_map(|p| p.stopped).collect();
    stopped.sort();
    stopped.dedup();
    Ok(json!({"widgets": widgets, "stopped": stopped}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use rsb_core::preset::Scheme;
    use rsb_core::services::ServiceId;

    const STUDIO: &str = include_str!("../tests/looks/page011-studio.rsblook");
    const FOCUS: &str = include_str!("../tests/looks/page011-focus.rsblook");

    fn env() -> PathEnv {
        PathEnv { home: "C:/Users/x".into(), appdata: "".into(), local_appdata: "".into(), temp: "".into() }
    }

    fn dark(width: u32) -> PictureOpts {
        PictureOpts { themes: vec![Scheme::Dark], width, scale: 1.0 }
    }

    /// An item as (id, risky, blocked).
    type Row = (String, bool, Option<&'static str>);

    /// The items of `look` by widget, sorted by id.
    fn listed(look: &Look, perms: &BTreeMap<String, Permissions>) -> BTreeMap<String, Vec<Row>> {
        let rows = |w: WidgetItems| {
            let mut rows: Vec<Row> = w.items.into_iter().map(|i| (i.id, i.risky, i.blocked)).collect();
            rows.sort();
            (w.widget, rows)
        };
        items(look, perms, &env()).into_iter().map(rows).collect()
    }

    #[test]
    fn net_makes_the_looks_reads_risky() {
        let look = look::parse(FOCUS).unwrap();
        let reads = Permissions { read: vec![ServiceId::Window, ServiceId::Media], ..Permissions::default() };
        let mut perms = BTreeMap::from([("page011/pomodoro".to_string(), reads)]);
        let quiet = listed(&look, &perms);
        assert_eq!(
            quiet["page011/pomodoro"],
            [("read:media".to_string(), false, None), ("read:window".to_string(), false, None)]
        );
        assert_eq!(quiet["page011/weather"], [], "a widget with no table asks for nothing");
        let net = Permissions { net: vec!["api.open-meteo.com".into()], ..Permissions::default() };
        perms.insert("page011/weather".into(), net);
        let loud = listed(&look, &perms);
        assert_eq!(
            loud["page011/pomodoro"],
            [("read:media".to_string(), true, None), ("read:window".to_string(), true, None)],
            "another widget of the look can send what these read"
        );
        assert_eq!(loud["page011/weather"], [("net:api.open-meteo.com".to_string(), true, None)]);
        let w = &items(&look, &perms, &env())[0];
        assert_eq!(
            (w.widget.as_str(), w.file.as_str(), w.summary.as_str()),
            ("page011/pomodoro", "widgets/page011/pomodoro.luau", "A focus timer.")
        );
    }

    #[test]
    fn file_and_net_in_one_look_is_blocked() {
        let look = look::parse(FOCUS).unwrap();
        let files =
            Permissions { file: vec!["~/notes.txt".into()], control: vec![ServiceId::Media], ..Permissions::default() };
        let mut perms = BTreeMap::from([("page011/pomodoro".to_string(), files)]);
        assert_eq!(
            listed(&look, &perms)["page011/pomodoro"],
            [("control:media".to_string(), false, None), ("file:~/notes.txt".to_string(), true, None)]
        );
        let net = Permissions { net: vec!["api.open-meteo.com".into()], ..Permissions::default() };
        perms.insert("page011/weather".into(), net);
        assert_eq!(
            listed(&look, &perms)["page011/pomodoro"],
            [
                ("control:media".to_string(), false, None),
                ("file:~/notes.txt".to_string(), true, Some("can send your files out"))
            ],
            "a control item stays as it was"
        );
    }

    #[test]
    fn clean_up_deletes_only_old_folders_of_its_own_names() {
        let dir = TempDir::new("look-clean");
        let own = "0123456789abcdef0123456789abcdef";
        let run = format!("{own}-4242");
        let names = [own, &run, "0123456789abcdef0123456789abcdeg", "keep", &own[1..]];
        for n in names {
            fs::create_dir_all(dir.path().join(n).join("inner")).unwrap();
        }
        fs::write(dir.path().join("fedcba9876543210fedcba9876543210"), "a file, not a folder").unwrap();
        let now = SystemTime::now();
        let copies = |name: &str| is_hex(name, 32);
        clean_up(dir.path(), now, copies);
        assert!(names.iter().all(|n| dir.path().join(n).exists()), "nothing is an hour old yet");
        let later = now + Duration::from_secs(2 * 60 * 60);
        clean_up(dir.path(), later, copies);
        assert!(!dir.path().join(own).exists());
        assert!(names[1..].iter().all(|n| dir.path().join(n).exists()));
        assert!(dir.path().join("fedcba9876543210fedcba9876543210").is_file());
        clean_up_low(dir.path(), later);
        assert!(!dir.path().join(&run).exists());
        assert!(names[2..].iter().all(|n| dir.path().join(n).exists()));

        // A link at `rsb` or `looks`: nothing below it is touched.
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("looks").join(&run)).unwrap();
        let link = dir.path().join("rsb");
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
        assert!(is_reparse(&link) && !is_reparse(&real));
        clean_up_low(&link.join("looks"), later);
        assert!(real.join("looks").join(&run).exists());
        fs::remove_dir(&link).unwrap();
    }

    /// A PNG that `png_size` reads as `w` x `h`: signature, header, end.
    fn fake_png(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        b.extend_from_slice(b"IHDR");
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        b.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]);
        b
    }

    #[test]
    fn a_preview_of_the_wrong_size_is_not_kept() {
        let dir = TempDir::new("look-previews");
        let (from, to) = (dir.path().join("low"), dir.path().join("saved"));
        fs::create_dir_all(&from).unwrap();
        let put = |theme: Scheme, width: u32, png: Vec<u8>| {
            let prefix = preview::file_prefix("ann-tiny", theme, false, false, width, 1.0);
            fs::write(from.join(format!("{prefix}0123456789abcdef.png")), png).unwrap();
        };
        let both = PictureOpts { themes: vec![Scheme::Dark, Scheme::Light], width: 800, scale: 1.0 };
        put(Scheme::Dark, 800, fake_png(800, 44));
        put(Scheme::Light, 800, fake_png(801, 44));
        let kept = copy_previews(&from, &to, "ann-tiny", &both);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(
            (kept[0]["theme"].as_str(), kept[0]["width"].as_u64(), kept[0]["height"].as_u64()),
            (Some("dark"), Some(800), Some(44))
        );
        assert_eq!(kept[0]["path"], to.join("dark-800.png").display().to_string());
        assert!(!to.join("light-800.png").exists(), "the wrong width is not kept");

        for (h, keep) in [(257, false), (256, true), (0, false)] {
            put(Scheme::Light, 800, fake_png(800, h));
            assert_eq!(copy_previews(&from, &to, "ann-tiny", &both).len(), 1 + usize::from(keep), "height {h}");
            assert_eq!(to.join("light-800.png").exists(), keep, "height {h}");
        }
        let twice = PictureOpts { themes: vec![Scheme::Light], width: 800, scale: 2.0 };
        let prefix = preview::file_prefix("ann-tiny", Scheme::Light, false, false, 800, 2.0);
        fs::write(from.join(format!("{prefix}0123456789abcdef.png")), fake_png(800, 300)).unwrap();
        assert_eq!(copy_previews(&from, &to, "ann-tiny", &twice).len(), 1, "256 x scale");
        // Too large, not a picture, or two candidates: nothing is kept.
        let png = fake_png(640, 40);
        let pad = vec![0; MAX_PREVIEW as usize + 1 - png.len()];
        put(Scheme::Dark, 640, [&png[..33], &pad, &png[33..]].concat());
        assert!(copy_previews(&from, &to, "ann-tiny", &dark(640)).is_empty());
        put(Scheme::Dark, 640, b"not a png".to_vec());
        assert!(copy_previews(&from, &to, "ann-tiny", &dark(640)).is_empty());
        assert!(!to.join("dark-640.png").exists());
        let prefix = preview::file_prefix("ann-tiny", Scheme::Dark, false, false, 640, 1.0);
        fs::write(from.join(format!("{prefix}1111111111111111.png")), fake_png(640, 40)).unwrap();
        fs::write(from.join(format!("{prefix}2222222222222222.png")), fake_png(640, 40)).unwrap();
        assert!(copy_previews(&from, &to, "ann-tiny", &dark(640)).is_empty());
    }

    /// A look by Ann with one widget, `ann/meter`, whose source is `meter`.
    fn tiny(meter: &str) -> String {
        format!(
            "rsblook = 1\nid = \"ann-tiny\"\ntitle = \"Tiny\"\nauthor = \"Ann\"\ndescription = \"A tiny bar.\"\ntags = [\"widgets\"]\n\n[widgets]\n\"ann/meter\" = \"A meter.\"\n\n[files]\n\"preset.toml\" = '''\n[[bar]]\nleft = [\"ann/meter\"]\ncenter = []\nright = [\"clock\"]\n\n[about]\ntitle = \"Tiny\"\ndescription = \"A tiny bar.\"\nschemes = [\"dark\", \"light\"]\ntune = [{{ var = \"accent\", label = \"Accent\" }}]\n'''\n\"preset.css\" = '''bar {{ background: #000; }}\n'''\n\"widgets/ann/meter.luau\" = '''{meter}'''\n"
        )
    }

    /// `check_in` with its folders under `dir` and the child run in this
    /// process (so not at Low integrity), on the look `text`.
    fn check_here(dir: &TempDir, text: &str, picture: &PictureOpts) -> (PathBuf, Result<Value, SettingsError>) {
        let low = dir.path().join("low");
        let child = |run: &str| -> Result<Vec<u8>, String> {
            let reply: Reply =
                sandbox_in(&dir.path().join("looks"), run_folder(run).unwrap(), &low.join(run), picture).into();
            Ok(reply.to_line().into_bytes())
        };
        let r = check_with(dir, text, picture, &|_, _| false, &child);
        assert_eq!(fs::read_dir(&low).map_or(0, Iterator::count), 0, "the child's folder went, whatever the answer");
        (dir.path().join("looks"), r)
    }

    /// `check_in` with its folders under `dir`, on the look `text`.
    fn check_with(
        dir: &TempDir,
        text: &str,
        picture: &PictureOpts,
        detected: &dyn Fn(&str, &str) -> bool,
        child: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Value, SettingsError> {
        let dirs = Dirs { looks: dir.path().join("looks"), low: dir.path().join("low") };
        let file = dir.path().join("a look.rsblook");
        fs::write(&file, text).unwrap();
        check_in(&dir.path().join("cfg"), &file, picture, &dirs, detected, child)
    }

    #[test]
    fn what_windows_security_detects_never_runs() {
        let dir = TempDir::new("look-check-detected");
        let detected = |rel: &str, _: &str| rel == "widgets/page011/sysgraph.luau";
        let never = |_: &str| -> Result<Vec<u8>, String> { panic!("the child was started") };
        let e = check_with(&dir, STUDIO, &dark(800), &detected, &never).unwrap_err();
        assert_eq!(e.code, ErrorCode::LookBlocked);
        assert_eq!(e.message, "Windows Security blocked widgets/page011/sysgraph.luau");
    }

    #[test]
    fn a_child_that_leaves_a_widget_out_fails_the_check() {
        let dir = TempDir::new("look-check-liar");
        let child = |_: &str| Ok(Reply::Ok(json!({"widgets": {}, "stopped": []})).to_line().into_bytes());
        let e = check_with(&dir, STUDIO, &dark(800), &|_, _| false, &child).unwrap_err();
        assert_eq!(e.code, ErrorCode::RenderFailed);
        assert!(e.message.ends_with("it did not describe page011/nowplaying"), "{}", e.message);
    }

    #[test]
    fn only_the_exact_file_astur_checked_is_verified() {
        let is = |text: &str| verified(&sha256(text.as_bytes()).unwrap());
        assert!(is(include_str!("../tests/looks/page011-focus.rsblook")));
        assert!(is(include_str!("../tests/looks/page011-quiet.rsblook")));
        assert!(is(STUDIO));
        // Still says it is by Page011.
        assert!(!is(&STUDIO.replace("graphite", "granite")));
        assert!(!verified(""));
    }

    #[test]
    fn a_run_folder_that_will_not_empty_fails_the_check() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new("look-check-planted");
        let low = dir.path().join("low");
        fs::create_dir_all(&low).unwrap();
        // Not shared for delete, so it stays.
        let _held = fs::OpenOptions::new().write(true).create_new(true).share_mode(1).open(low.join("x.png")).unwrap();
        let hash = sha256(STUDIO.as_bytes()).unwrap();
        let folder = folder_of(&hash);
        save(&dir.path().join("looks").join(folder).join(SOURCE), STUDIO.as_bytes()).unwrap();
        let e = sandbox_in(&dir.path().join("looks"), folder, &low, &dark(800)).unwrap_err();
        assert_eq!(e.message, "its folder could not be emptied");
    }

    #[test]
    fn checking_again_keeps_the_copy_from_the_clean_up() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new("look-check-again");
        let (looks, r) = check_here(&dir, STUDIO, &dark(800));
        let saved = looks.join(folder_of(r.unwrap()["hash"].as_str().unwrap()));
        let minutes = |n: u64| Duration::from_secs(n * 60);
        // A folder opens only with FILE_FLAG_BACKUP_SEMANTICS; FILE_WRITE_ATTRIBUTES sets its time.
        let folder = fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(&saved).unwrap();
        folder.set_modified(SystemTime::now() - minutes(58)).unwrap();
        drop(folder);
        check_here(&dir, STUDIO, &dark(800)).1.unwrap();
        clean_up(&looks, SystemTime::now() + minutes(5), |_| true);
        assert!(saved.join(CHECK).exists());
    }

    #[test]
    fn what_check_saves_loads_back_with_its_declared_permissions() {
        let dir = TempDir::new("look-check-studio");
        let (looks, r) = check_here(&dir, STUDIO, &dark(1440));
        let (look, perms) = load_saved_in(&looks, r.unwrap()["hash"].as_str().unwrap()).unwrap();
        assert_eq!(look.id, "page011-studio");
        let media =
            Permissions { read: vec![ServiceId::Media], control: vec![ServiceId::Media], ..Permissions::default() };
        let want = [("page011/nowplaying", media), ("page011/sysgraph", Permissions::default())];
        assert_eq!(perms, want.map(|(r, p)| (r.to_string(), p)).into());
    }

    #[test]
    fn a_look_is_named_by_its_sha_256() {
        assert_eq!(sha256(b"abc").unwrap(), "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn a_bad_look_message_is_short_and_escaped() {
        let e = bad_look((1..=12).map(|n| format!("{n}\u{1b}[2J\u{202e}")).collect());
        assert!(
            e.message.starts_with("1\\x1b[2J\\u{202e}; 2\\x1b") && e.message.ends_with("; and 2 more"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("11\\x1b"), "{}", e.message);
        let e = bad_look(vec!["\u{e9}".repeat(5000); 11]);
        assert!(e.message.len() <= MAX_TEXT && e.message.ends_with("; and 1 more"), "{}", e.message.len());
        // The child's own words go the same way.
        let line = Reply::Err(SettingsError::new(ErrorCode::BadLook, "a/b: \u{1b}]0;owned")).to_line();
        assert_eq!(child_report(line.as_bytes()).unwrap_err().message, "a/b: \\x1b]0;owned");
    }

    #[test]
    fn the_saved_copy_must_still_be_the_bytes_checked() {
        let dir = TempDir::new("look-saved");
        let looks = dir.path().join("looks");
        let quiet = include_str!("../tests/looks/page011-quiet.rsblook");
        let hash = sha256(quiet.as_bytes()).unwrap();
        let code = |h: &str| load_saved_in(&looks, h).unwrap_err().code;
        assert_eq!(code(&hash), ErrorCode::FileChanged, "never checked");
        for bad in ["", "none", "page011-studio", "fnv1a64:0123456789abcdef", &hash[..70], &hash.to_uppercase()] {
            assert_eq!(code(bad), ErrorCode::BadUsage, "{bad}");
        }
        let saved = looks.join(folder_of(&hash));
        fs::create_dir_all(&saved).unwrap();
        fs::write(saved.join(SOURCE), quiet).unwrap();
        assert_eq!(code(&hash), ErrorCode::FileChanged, "no check.json");
        fs::write(saved.join(CHECK), r#"{"widgets":{}}"#).unwrap();
        assert_eq!(load_saved_in(&looks, &hash).unwrap().0.id, "page011-quiet");
        fs::write(saved.join(SOURCE), format!("{quiet}\n")).unwrap();
        assert_eq!(code(&hash), ErrorCode::FileChanged, "different bytes");
    }

    #[test]
    fn check_refuses_a_look_that_does_not_load_or_declares_nonsense() {
        let dir = TempDir::new("look-check-bad");
        let broken = "local rsb = require(\"@rsb\")\nerror(\"boom\")\n";
        let e = check_here(&dir, &tiny(broken), &dark(800)).1.unwrap_err();
        assert_eq!(e.code, ErrorCode::BadLook);
        assert!(e.message.starts_with("ann/meter: ") && e.message.contains("boom"), "{}", e.message);
        let unknown = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n\tpermissions = { colour = { \"red\" } },\n\tsetup = function() return rsb.text(\"m\") end,\n}\n";
        let e = check_here(&dir, &tiny(unknown), &dark(800)).1.unwrap_err();
        assert_eq!(e.code, ErrorCode::BadLook);
        assert!(e.message.contains("ann/meter: unknown permission 'colour'"), "{}", e.message);
        let e = check_here(&dir, &tiny(unknown).replace("id = \"ann-tiny\"", "id = \"bob-tiny\""), &dark(800))
            .1
            .unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (ErrorCode::BadLook, "id must start with 'ann-'"));
    }

    #[test]
    fn check_refuses_permissions_that_cannot_be_listed_as_they_are() {
        let dir = TempDir::new("look-check-asks");
        let asks = |permissions: &str| {
            let meter = format!(
                "local rsb = require(\"@rsb\")\nlocal a, b, c = \"/fo \\u{{202e}}vsc\", \"t\\u{{430}}sklist\", \"~/no\\u{{a0}}tes.txt\"\nlocal long, many = string.rep(\"x\", 201), {{}}\nfor i = 1, 60 do many[i] = {{ \"tasklist\", string.rep(\"x\", 200) .. i }} end\nfor i = 1, 60 do many[i][2] = string.sub(many[i][2], 10) end\nreturn rsb.widget {{\n\tpermissions = {{ {permissions} }},\n\tsetup = function() return rsb.text(\"m\") end,\n}}\n"
            );
            check_here(&dir, &tiny(&meter), &dark(800)).1.map_err(|e| (e.code, e.message))
        };
        assert!(asks("exec = { { \"tasklist\", \"/fo\", \"csv\" } }").is_ok());
        let bad = |m: &str| Err((ErrorCode::BadLook, m.to_string()));
        for text in ["exec = { { \"tasklist\", a } }", "exec = { b }", "file = { c }"] {
            assert_eq!(asks(text), bad("ann/meter: permissions may hold only plain ASCII text"), "{text}");
        }
        assert_eq!(
            asks("exec = { { \"tasklist\", long } }"),
            bad("ann/meter: permissions take at most 64 entries a list and 200 characters each")
        );
        assert_eq!(asks("exec = many"), bad("it asks for too many permissions"));
    }

    #[test]
    fn check_reads_only_a_plain_path_of_at_most_2_mib() {
        let dir = TempDir::new("look-check-path");
        let dirs = Dirs { looks: dir.path().join("looks"), low: dir.path().join("low") };
        let never = |_: &str| -> Result<Vec<u8>, String> { panic!("the child was started") };
        let code = |file: &Path| check_in(dir.path(), file, &dark(800), &dirs, &|_, _| false, &never).unwrap_err().code;
        let file = dir.path().join("a.rsblook");
        fs::write(&file, STUDIO).unwrap();
        assert_eq!(code(&PathBuf::from(format!("{}:Zone.Identifier", file.display()))), ErrorCode::BadUsage);
        assert_eq!(code(Path::new("NUL")), ErrorCode::BadUsage);
        assert_eq!(code(Path::new(r"\\.\C:\a.rsblook")), ErrorCode::BadUsage);
        assert_eq!(code(&dir.path().join("missing.rsblook")), ErrorCode::BadUsage);
        fs::write(&file, " ".repeat(MAX_READ as usize + 1)).unwrap();
        assert_eq!(code(&file), ErrorCode::BadLook);
        assert!(!dirs.looks.exists(), "nothing is saved for a file that was refused");
    }

    #[test]
    fn the_childs_report_is_cut_and_its_failures_are_named() {
        let long = "x".repeat(10_000);
        let line = Reply::Ok(json!({"widgets": {"a/b": {"permissions": {"net": [long]}}}})).to_line();
        let v = child_report(line.as_bytes()).unwrap();
        assert_eq!(v["widgets"]["a/b"]["permissions"]["net"][0].as_str().unwrap().len(), MAX_TEXT);
        let bad = Reply::Err(SettingsError::new(ErrorCode::BadLook, "a/b: boom")).to_line();
        assert_eq!(child_report(bad.as_bytes()).unwrap_err().code, ErrorCode::BadLook);
        let other = Reply::Err(SettingsError::new(ErrorCode::BadUsage, "no")).to_line();
        assert_eq!(child_report(other.as_bytes()).unwrap_err().code, ErrorCode::RenderFailed);
        assert_eq!(child_report(b"").unwrap_err().code, ErrorCode::RenderFailed);
        assert_eq!(child_report(b"{\"ok\": true").unwrap_err().code, ErrorCode::RenderFailed);
    }

    #[test]
    fn the_sandbox_runs_only_at_low_integrity_and_takes_only_its_run_names() {
        let own = "0123456789abcdef0123456789abcdef";
        let run = format!("{own}-4242");
        assert_eq!(run_folder(&run), Some(own));
        for bad in [own, &run[..33], &run.to_uppercase(), &format!("{run}x"), "..-1", &format!("{own}-12345678901")] {
            assert_eq!(run_folder(bad), None, "{bad}");
        }
        let Reply::Err(e) = sandbox("nope", &dark(800)) else { panic!("ran") };
        assert_eq!(e.code, ErrorCode::BadUsage);
        // This test process is not Low integrity.
        let Reply::Err(e) = sandbox(&run, &dark(800)) else { panic!("ran") };
        assert_eq!(e.code, ErrorCode::BadUsage);
        assert!(e.message.contains("Low integrity"), "{}", e.message);
    }
}
