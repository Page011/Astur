//! A shared look (`.rsblook`): one TOML file holding a preset, its CSS and
//! the look's own widgets. `parse` reads it and `validate` holds every rule,
//! so `rsb install --check`, `rsb install` and the tests all judge a look the
//! same way.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::config::{WidgetRef, is_user_preset_name, load_config_as};
use crate::css::Stylesheet;
use crate::diag::{Diagnostic, is_invisible_control};
use crate::installed;
use crate::permissions::is_device_name;
use crate::preset::{MAX_TITLE, parse_about};

/// The format this build reads.
pub const FORMAT: i64 = 1;

const MAX_ID: usize = 32;
const MAX_DESCRIPTION: usize = 200;
const MAX_SUMMARY: usize = 140;
const MAX_TAGS: usize = 3;
const MAX_TAG: usize = 20;
const MAX_FILES: usize = 50;
const MAX_FILE: usize = 256 * 1024;
/// The bar works through the sheet for everything it draws, so it is kept smaller.
const MAX_CSS: usize = 64 * 1024;
const MAX_TOTAL: usize = 1024 * 1024;

/// The two preset files every look has.
const PRESET_TOML: &str = "preset.toml";
const PRESET_CSS: &str = "preset.css";

/// One `.rsblook` file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub rsblook: i64,
    /// `<author lower>-<name>`: the preset's name once installed.
    pub id: String,
    pub title: String,
    /// A GitHub name, as the look gives it: it proves nothing about who made it.
    pub author: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `<author lower>/<name>` -> one line saying what that widget does.
    #[serde(default)]
    pub widgets: BTreeMap<String, String>,
    /// `preset.toml`, `preset.css` and `widgets/<author lower>/<name>.luau`
    /// or `.svg` -> the file's text.
    pub files: BTreeMap<String, String>,
}

impl Look {
    /// Where the file `key` of `[files]` goes in the config folder:
    /// `presets/<id>.toml`, `presets/<id>.css`, or the widget path as it is.
    pub fn installed_path(&self, key: &str) -> String {
        match key {
            PRESET_TOML => format!("presets/{}.toml", self.id),
            PRESET_CSS => format!("presets/{}.css", self.id),
            other => other.to_string(),
        }
    }

    /// Every file as it is installed (`installed_path`), with its text,
    /// sorted by that path.
    pub fn installed_files(&self) -> BTreeMap<String, &str> {
        self.files.iter().map(|(k, text)| (self.installed_path(k), text.as_str())).collect()
    }

    /// The widgets: (`page011/nowplaying`, `widgets/page011/nowplaying.luau`,
    /// its source), sorted by ref.
    pub fn widget_files(&self) -> Vec<(String, &str, &str)> {
        self.files
            .iter()
            .filter_map(|(k, text)| {
                let r = k.strip_prefix("widgets/")?.strip_suffix(".luau")?;
                Some((r.to_string(), k.as_str(), text.as_str()))
            })
            .collect()
    }
}

/// Reads a `.rsblook`. An `Err` holds what is wrong, for the person.
pub fn parse(text: &str) -> Result<Look, Vec<String>> {
    let newer = "this look needs a newer Astur".to_string();
    match toml::from_str::<Look>(text) {
        Ok(look) if look.rsblook == FORMAT => Ok(look),
        Ok(look) if look.rsblook > FORMAT => Err(vec![newer]),
        Ok(_) => Err(vec![format!("rsblook must be {FORMAT}")]),
        Err(e) => {
            // A newer format may add keys: say that, not which key is unknown.
            #[derive(Deserialize)]
            struct Format {
                rsblook: Option<i64>,
            }
            if let Ok(Format { rsblook: Some(n) }) = toml::from_str::<Format>(text)
                && n > FORMAT
            {
                return Err(vec![newer]);
            }
            let line = e.span().map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
            let message = e.message().trim_end().to_string();
            Err(vec![match line {
                Some(n) => format!("line {n}: {message}"),
                None => message,
            }])
        }
    }
}

/// Every rule a look breaks, in plain words; empty when it may be installed.
/// `builtins` are the built-in widget names (`clock`, `cpu`, ...): the only
/// names besides its own widgets that the look's preset may use.
pub fn validate(look: &Look, builtins: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    let author = look.author.to_ascii_lowercase();

    if !is_id(&look.id) {
        errors.push("id must be author-name: lower-case letters, digits and '-'".to_string());
    }
    if look.id.len() > MAX_ID {
        errors.push(format!("id is longer than {MAX_ID} characters"));
    }
    // `custom` has no '-', so the id rule already refuses it.
    if is_id(&look.id) && !is_user_preset_name(&look.id) {
        errors.push(format!("'{}' is a built-in name", look.id));
    }
    if !look.id.starts_with(&format!("{author}-")) {
        errors.push(format!("id must start with '{author}-'"));
    }
    errors.extend(author_problem(&look.author));
    field("title", &look.title, MAX_TITLE, &mut errors);
    field("description", &look.description, MAX_DESCRIPTION, &mut errors);
    if look.tags.len() > MAX_TAGS {
        errors.push(format!("at most {MAX_TAGS} tags"));
    }
    for t in &look.tags {
        if t.chars().count() > MAX_TAG || bad_field(t) {
            errors.push(format!("the tag '{}' is over {MAX_TAG} characters or has odd characters", t.escape_debug()));
        }
    }

    // The files: names first, then sizes and text.
    let mut own = BTreeSet::new();
    for key in look.files.keys() {
        match widget_name(key, &author) {
            Ok(Some((name, true))) => {
                own.insert(format!("{author}/{name}"));
            }
            Ok(_) => {}
            Err(e) => errors.push(format!("{key}: {e}")),
        }
    }
    for need in [PRESET_TOML, PRESET_CSS] {
        if !look.files.contains_key(need) {
            errors.push(format!("{need} is missing"));
        }
    }
    if look.files.len() > MAX_FILES {
        errors.push(format!("more than {MAX_FILES} files"));
    }
    let total: usize = look.files.values().map(String::len).sum();
    if total > MAX_TOTAL {
        errors.push("the look is bigger than 1 MB".to_string());
    }
    for (key, text) in &look.files {
        let max = if key == PRESET_CSS { MAX_CSS } else { MAX_FILE };
        if text.len() > max {
            errors.push(format!("{key}: bigger than {} KB", max / 1024));
        }
        if bad_text(text) {
            errors.push(format!("{key}: has control or invisible characters"));
        }
        if installed::has_marker(text) {
            errors.push(format!("{key}: a line starts like the line install adds (rsblook:); remove it"));
        }
        if key.ends_with(".svg") {
            errors.extend(svg_problem(text).map(|e| format!("{key}: {e}")));
        }
        if key.ends_with(".luau")
            && let Err(e) = permissions_text(text)
        {
            errors.push(format!("{key}: {e}"));
        }
    }

    // `[widgets]`: one plain line per widget.
    for r in &own {
        match look.widgets.get(r) {
            None => errors.push(format!("[widgets] needs \"{r}\" = \"what it does, in one line\"")),
            Some(line) if line.trim().is_empty() || line.chars().count() > MAX_SUMMARY || bad_field(line) => errors
                .push(format!(
                    "the [widgets] line for {r} is empty, over {MAX_SUMMARY} characters or has odd characters"
                )),
            Some(_) => {}
        }
    }
    for r in look.widgets.keys() {
        if !own.contains(r) {
            errors.push(format!("[widgets] names '{r}', which isn't one of this look's widgets"));
        }
    }

    if let Some(css) = look.files.get(PRESET_CSS) {
        errors.extend(css_problems(css).into_iter().map(|e| format!("{PRESET_CSS}: {e}")));
    }
    if let Some(toml) = look.files.get(PRESET_TOML) {
        let mut allowed: Vec<String> = builtins.to_vec();
        allowed.extend(own.iter().cloned());
        errors.extend(preset_problems(toml, &look.title, &allowed).into_iter().map(|e| format!("{PRESET_TOML}: {e}")));
    }
    errors
}

/// What is wrong with an author name. Its lower-case form is a folder in `widgets`.
pub(crate) fn author_problem(author: &str) -> Option<String> {
    if !(1..=39).contains(&author.len()) || !author.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Some("author must be a GitHub name: letters, digits and '-', at most 39".into());
    }
    let reserved = author.eq_ignore_ascii_case("lib") || is_device_name(author);
    reserved.then(|| format!("author '{author}' is a reserved name"))
}

/// `^[a-z0-9]+(-[a-z0-9]+)+$`
fn is_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() >= 2
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

fn field(name: &str, value: &str, max: usize, errors: &mut Vec<String>) {
    if value.chars().all(|c| c.is_whitespace() || c == '\u{fe0f}') {
        errors.push(format!("'{name}' is missing"));
    } else if value.chars().count() > max {
        errors.push(format!("the {name} is longer than {max} characters"));
    } else if bad_field(value) {
        errors.push(format!("'{name}' has control or invisible characters"));
    }
}

/// A one-line field: no control character at all.
fn bad_field(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_invisible_control(c))
}

/// A file: control characters other than tab, LF and CRLF (a lone CR too).
fn bad_text(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let bad = match c {
            '\t' | '\n' => false,
            '\r' => chars.peek() != Some(&'\n'),
            c => c.is_control() || is_invisible_control(c),
        };
        if bad {
            return true;
        }
    }
    false
}

/// For a `[files]` key: `Ok(None)` for the preset files, `Ok(Some((name,
/// is_luau)))` for `widgets/<author>/<name>.luau|.svg`, else what is wrong.
pub(crate) fn widget_name<'k>(key: &'k str, author: &str) -> Result<Option<(&'k str, bool)>, String> {
    if key == PRESET_TOML || key == PRESET_CSS {
        return Ok(None);
    }
    if key.contains('\\') || key.split('/').any(|p| p == "..") {
        return Err("'..' and '\\' are not allowed in file names".into());
    }
    let only = "only preset.toml, preset.css and widgets/<author>/<name>.luau or .svg are allowed";
    let rest = key.strip_prefix("widgets/").ok_or(only)?;
    let parts: Vec<&str> = rest.split('/').collect();
    let file = match parts.as_slice() {
        [_] => {
            return Err(format!(
                "widgets go in widgets/{author}/ (a file directly in widgets/ could replace a built-in)"
            ));
        }
        [folder, file] if *folder == author => *file,
        [_, _] => return Err(format!("widgets go in widgets/{author}/")),
        _ => return Err(format!("no folders inside widgets/{author}/")),
    };
    let (name, luau) = match file.rsplit_once('.') {
        Some((n, "luau")) => (n, true),
        Some((n, "svg")) => (n, false),
        _ => return Err(only.into()),
    };
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err("a widget name may only use a-z, 0-9, _ and -".into());
    }
    if matches!(name, "init" | "lib") || is_device_name(name) {
        return Err(format!("'{name}' is a reserved name"));
    }
    WidgetRef::parse(&format!("{author}/{name}"))?;
    Ok(Some((name, luau)))
}

/// What RSB's own CSS parser makes of the preset's sheet: nothing to report
/// (a warning puts an error plate on the bar too) and no fonts. Then a plain
/// text net over the whole file, comments included: no `url(`, no `@import`
/// and no escaped at-rule (the parser does not decode `@\69mport`, so it would
/// only skip it, but nothing honest writes one).
fn css_problems(css: &str) -> Vec<String> {
    let (sheet, diags) = Stylesheet::parse(css, PRESET_CSS);
    let mut out: Vec<String> = diags.iter().map(at_line).collect();
    if !sheet.font_faces().is_empty() {
        out.push("@font-face is not allowed".to_string());
    }
    let lower = css.to_ascii_lowercase();
    if lower.contains("url(") || lower.contains("@import") || lower.contains("@\\") {
        out.push("url(), @import and escaped at-rules are not allowed, comments included".to_string());
    }
    out
}

/// `line N: message` for a diagnostic of one of the look's files.
fn at_line(d: &Diagnostic) -> String {
    match &d.pos {
        Some(p) => format!("line {}: {}", p.line, d.message),
        None => d.message.clone(),
    }
}

/// Every `href` points inside the file (`#id`), and no ENTITY can pull
/// anything else in: RSB follows neither, but a browser opening the file would.
fn svg_problem(svg: &str) -> Option<String> {
    let lower = svg.to_ascii_lowercase();
    if lower.contains("<!entity") {
        return Some("<!ENTITY is not allowed".into());
    }
    let b = lower.as_bytes();
    for (at, _) in lower.match_indices("href") {
        let mut i = at + 4;
        let skip = |i: &mut usize| {
            while b.get(*i).is_some_and(u8::is_ascii_whitespace) {
                *i += 1;
            }
        };
        skip(&mut i);
        let mut inside = b.get(i) == Some(&b'=');
        i += 1;
        skip(&mut i);
        inside &= matches!(b.get(i), Some(b'"' | b'\''));
        inside &= b.get(i + 1) == Some(&b'#');
        if !inside {
            return Some("an href may only point inside the file (href=\"#id\")".into());
        }
    }
    None
}

/// The preset reads clean as a preset through the config reader, has one bar
/// (the check draws one), names only `allowed` widgets in its zones and
/// `[widget]` tables (a look must not steer the user's own widgets), and its
/// `[about]` has the look's title and only visible text, TOML escapes read.
fn preset_problems(toml: &str, title: &str, allowed: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    // Any name that is not built in: the text is read as the user's own preset.
    let load = load_config_as(None, "look", &|_| Some(toml.to_string()));
    out.extend(load.diagnostics.iter().map(at_line));
    if let Some(config) = &load.config {
        if config.bars.len() > 1 {
            out.push("a look has one [[bar]]".to_string());
        }
        let zones = config.bars.iter().flat_map(|b| b.left.iter().chain(&b.center).chain(&b.right));
        let refs =
            zones.map(|z| z.widget.clone()).chain(config.widgets.keys().filter_map(|k| WidgetRef::parse(k).ok()));
        let mut named = BTreeSet::new();
        for r in refs {
            if !allowed.contains(&r.name) && named.insert(r.name.clone()) {
                out.push(format!(
                    "'{r}' is not a built-in widget or one of this look's own; a look can't use your widgets"
                ));
            }
        }
    }
    match parse_about(toml, PRESET_TOML) {
        Ok(a) => {
            if a.title != title {
                out.push(format!("[about] title \"{}\" is not the look's title \"{title}\"", a.title));
            }
            if bad_field(&a.description) || a.tune.iter().any(|t| bad_field(&t.label)) {
                out.push("[about] has control or invisible characters".to_string());
            }
        }
        Err(d) => out.push(at_line(&d)),
    }
    out
}

/// The text of a widget's `permissions = { ... }` table, read without
/// running it, with each run of white space made one space. A look's widget may hold only one
/// plain table of names, strings, `=`, `,` and braces (braces nest for fixed
/// exec lines), and no other mention of `permissions`. The characters leave
/// out `$`, `[` and `]`, so `$option:` entries and IPv6 literals cannot be
/// written. No table at all is `{}`.
pub fn permissions_text(src: &str) -> Result<String, String> {
    const WORD: &str = "permissions";
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = src.as_bytes();
    let found: Vec<usize> = src
        .match_indices(WORD)
        .map(|(i, _)| i)
        .filter(|&i| {
            let before = i.checked_sub(1).map(|j| bytes[j]);
            let after = bytes.get(i + WORD.len()).copied();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
        .collect();
    let at = match found.as_slice() {
        [] => return Ok("{}".into()),
        [at] => *at,
        _ => return Err("'permissions' appears more than once: keep one table and no other mention".into()),
    };
    let rest = src[at + WORD.len()..].trim_start();
    let open = rest
        .strip_prefix('=')
        .map(str::trim_start)
        .filter(|r| r.starts_with('{'))
        .map(|r| src.len() - r.len())
        .ok_or("write permissions as one table: permissions = { ... }")?;
    const HOLDS: &str = "the permissions table may hold only names, strings, '=', ',' and braces (no comments)";
    let (mut depth, mut quote) = (0usize, None);
    for (i, c) in src[open..].char_indices() {
        // In a string a brace or `--` is only text. An escaped quote would fool this, so `\` is refused below.
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') => depth -= 1,
            (None, '-') if src[open + i..].starts_with("--") => return Err(HOLDS.into()),
            _ => {}
        }
        if depth == 0 {
            let text = src[open..=open + i].split_whitespace().collect::<Vec<_>>().join(" ");
            if text.contains("$option") {
                return Err("looks can't use $option entries".into());
            }
            let plain = text.chars().all(|c| c.is_ascii_alphanumeric() || " _\"',={}.:*/~%-".contains(c));
            if !plain {
                return Err(HOLDS.into());
            }
            return Ok(text);
        }
    }
    Err("the permissions table is not closed".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: &str = include_str!("../../rsb/tests/looks/page011-quiet.rsblook");
    const STUDIO: &str = include_str!("../../rsb/tests/looks/page011-studio.rsblook");
    const FOCUS: &str = include_str!("../../rsb/tests/looks/page011-focus.rsblook");

    /// The built-in widget names (`assets/widgets/*.luau`).
    fn builtins() -> Vec<String> {
        [
            "battery",
            "clock",
            "cpu",
            "dashboard",
            "date",
            "media",
            "memory",
            "network",
            "power",
            "record",
            "status",
            "text",
            "title",
            "tray",
            "volume",
            "workspaces",
        ]
        .map(String::from)
        .to_vec()
    }

    const PRESET: &str = "[[bar]]\nleft = [\"workspaces\", \"ann/meter\"]\nright = [\"clock\"]\n\n[widget.\"ann/meter\"]\nlimit = 3\n\n[about]\ntitle = \"Tiny\"\ndescription = \"A tiny bar.\"\nschemes = [\"dark\"]\ntune = [{ var = \"accent\", label = \"Accent\" }]\n";
    const CSS: &str = "bar { background: #000; }\n";
    const METER: &str = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n\tpermissions = { read = { \"media\" } },\n\tsetup = function() return rsb.text(\"m\") end,\n}\n";

    /// A small valid look by `Ann` with one widget, `ann/meter`.
    fn tiny() -> Look {
        Look {
            rsblook: 1,
            id: "ann-tiny".into(),
            title: "Tiny".into(),
            author: "Ann".into(),
            description: "A tiny bar.".into(),
            tags: vec!["widgets".into()],
            widgets: BTreeMap::from([("ann/meter".into(), "A meter.".into())]),
            files: BTreeMap::from([
                ("preset.toml".into(), PRESET.into()),
                ("preset.css".into(), CSS.into()),
                ("widgets/ann/meter.luau".into(), METER.into()),
            ]),
        }
    }

    fn errors_of(look: &Look) -> String {
        validate(look, &builtins()).join("\n")
    }

    /// `tiny()` changed by `f` breaks a rule that says `why`.
    fn refused(f: impl FnOnce(&mut Look), why: &str) {
        let mut look = tiny();
        f(&mut look);
        let errors = errors_of(&look);
        assert!(errors.contains(why), "want '{why}', got:\n{errors}");
    }

    fn with_file(look: &mut Look, key: &str, text: &str) {
        look.files.insert(key.into(), text.into());
    }

    #[test]
    fn look_parses_the_showcase_samples() {
        assert_eq!(errors_of(&tiny()), "");
        for (text, id, widgets) in [
            (QUIET, "page011-quiet", vec![]),
            (STUDIO, "page011-studio", vec!["page011/nowplaying", "page011/sysgraph"]),
            (FOCUS, "page011-focus", vec!["page011/pomodoro", "page011/weather"]),
        ] {
            let look = parse(text).unwrap();
            assert_eq!(look.id, id);
            assert_eq!(validate(&look, &builtins()), Vec::<String>::new(), "{id}");
            let refs: Vec<String> = look.widget_files().into_iter().map(|(r, _, _)| r).collect();
            assert_eq!(refs, widgets, "{id}");
            let files: Vec<String> = look.installed_files().into_keys().collect();
            assert!(files.starts_with(&[format!("presets/{id}.css"), format!("presets/{id}.toml")]), "{files:?}");
        }
        let studio = parse(STUDIO).unwrap();
        let (_, file, src) = &studio.widget_files()[0];
        assert_eq!(*file, "widgets/page011/nowplaying.luau");
        assert_eq!(permissions_text(src).unwrap(), "{ read = { \"media\" }, control = { \"media\" } }");
    }

    #[test]
    fn look_refuses_unknown_keys() {
        let text = format!("{}\n", QUIET.replacen("rsblook = 1", "rsblook = 1\nhomepage = \"https://x\"", 1));
        let e = parse(&text).unwrap_err().join("; ");
        assert!(e.contains("unknown field") && e.contains("homepage") && e.starts_with("line 4:"), "{e}");
        let e = parse("rsblook = 1\nid = \"a-b\"").unwrap_err().join("; ");
        assert!(e.contains("missing field"), "{e}");
        assert!(parse("not toml").is_err());
    }

    #[test]
    fn look_refuses_a_newer_format() {
        let newer = QUIET.replacen("rsblook = 1", "rsblook = 2", 1);
        assert_eq!(parse(&newer).unwrap_err(), ["this look needs a newer Astur"]);
        // A newer format with keys this build does not know says the same.
        let more = QUIET.replacen("rsblook = 1", "rsblook = 3\nsigned = true", 1);
        assert_eq!(parse(&more).unwrap_err(), ["this look needs a newer Astur"]);
        let older = QUIET.replacen("rsblook = 1", "rsblook = 0", 1);
        assert_eq!(parse(&older).unwrap_err(), ["rsblook must be 1"]);
    }

    #[test]
    fn look_id_starts_with_the_author() {
        refused(|l| l.id = "bob-tiny".into(), "id must start with 'ann-'");
        refused(|l| l.id = "anna-tiny".into(), "id must start with 'ann-'");
        refused(|l| l.id = "tiny".into(), "id must be author-name");
        refused(|l| l.id = "ann--tiny".into(), "id must be author-name");
        refused(|l| l.id = "Ann-tiny".into(), "id must be author-name");
        refused(|l| l.id = format!("ann-{}", "x".repeat(29)), "longer than 32");
    }

    #[test]
    fn look_id_is_a_user_preset_name() {
        // Built-in names cannot start with an author, but the rule stands on its own.
        let mut look = tiny();
        look.author = "astur".into();
        look.id = "astur-classic".into();
        assert!(errors_of(&look).contains("'astur-classic' is a built-in name"), "{}", errors_of(&look));
        look.author = "Custom".into();
        look.id = "custom".into();
        assert!(errors_of(&look).contains("id must be author-name"));
    }

    #[test]
    fn look_author_is_a_github_name() {
        refused(|l| l.author = "Ann Lee".into(), "author must be a GitHub name");
        refused(|l| l.author = "ann_lee".into(), "author must be a GitHub name");
        refused(|l| l.author = String::new(), "author must be a GitHub name");
        refused(|l| l.author = "a".repeat(40), "author must be a GitHub name");
        let mut look = tiny();
        look.author = "ANN".into();
        assert_eq!(errors_of(&look), "", "the folder and id use the lower-case form");
    }

    #[test]
    fn look_refuses_lib_and_device_names() {
        for author in ["lib", "Lib", "nul", "COM1"] {
            let mut look = tiny();
            look.author = author.into();
            let lower = author.to_ascii_lowercase();
            look.id = format!("{lower}-tiny");
            look.widgets = BTreeMap::new();
            look.files.remove("widgets/ann/meter.luau");
            let errors = errors_of(&look);
            assert!(errors.contains("is a reserved name"), "{author}: {errors}");
        }
        for name in ["lib", "init", "con", "aux"] {
            refused(
                |l| with_file(l, &format!("widgets/ann/{name}.svg"), "<svg/>"),
                &format!("'{name}' is a reserved name"),
            );
        }
    }

    #[test]
    fn look_files_are_preset_and_author_widgets_only() {
        refused(|l| with_file(l, "style.css", "a {}"), "style.css: only preset.toml");
        refused(|l| with_file(l, "widgets/ann/x.lua", "x"), "widgets/ann/x.lua: only preset.toml");
        refused(|l| with_file(l, "widgets/ann/x.LUAU", "x"), "only preset.toml");
        refused(|l| with_file(l, "widgets/bob/x.svg", "<svg/>"), "widgets/bob/x.svg: widgets go in widgets/ann/");
        refused(|l| with_file(l, "widgets/ann/Big.svg", "<svg/>"), "may only use a-z");
        refused(|l| with_file(l, &format!("widgets/ann/{}.svg", "x".repeat(61)), "<svg/>"), "is 65 bytes; at most 64");
        refused(|l| with_file(l, "fonts/a.ttf", "x"), "only preset.toml");
        refused(|l| _ = l.files.remove("preset.css"), "preset.css is missing");
        refused(|l| _ = l.files.remove("preset.toml"), "preset.toml is missing");
    }

    #[test]
    fn look_refuses_one_segment_and_nested_widget_paths() {
        refused(|l| with_file(l, "widgets/clock.luau", METER), "a file directly in widgets/ could replace a built-in");
        refused(|l| with_file(l, "widgets/ann/lib/x.luau", METER), "no folders inside widgets/ann/");
    }

    #[test]
    fn look_refuses_dot_dot_and_backslash() {
        refused(|l| with_file(l, "widgets/ann/../x.svg", "<svg/>"), "'..' and '\\' are not allowed");
        refused(|l| with_file(l, "widgets\\ann\\x.svg", "<svg/>"), "'..' and '\\' are not allowed");
        refused(|l| with_file(l, "../bar.toml", "x"), "'..' and '\\' are not allowed");
    }

    #[test]
    fn look_size_caps() {
        refused(
            |l| with_file(l, "widgets/ann/big.svg", &"x".repeat(MAX_FILE + 1)),
            "widgets/ann/big.svg: bigger than 256 KB",
        );
        refused(
            |l| with_file(l, "preset.css", &format!("{CSS}/*{}*/", "x".repeat(MAX_CSS))),
            "preset.css: bigger than 64 KB",
        );
        refused(
            |l| {
                for i in 0..5 {
                    with_file(l, &format!("widgets/ann/s{i}.svg"), &"x".repeat(MAX_FILE - 1));
                }
            },
            "the look is bigger than 1 MB",
        );
        refused(
            |l| {
                for i in 0..MAX_FILES {
                    with_file(l, &format!("widgets/ann/s{i}.svg"), "<svg/>");
                }
            },
            "more than 50 files",
        );
    }

    #[test]
    fn look_refuses_control_bidi_and_bom() {
        for bad in
            ["a\u{0}b", "a\rb", "a\u{1b}b", "a\u{7f}", "a\u{9b}b", "x\u{202e}y", "x\u{200b}y", "\u{feff}x", "x\u{2066}"]
        {
            refused(
                |l| with_file(l, "widgets/ann/x.svg", bad),
                "widgets/ann/x.svg: has control or invisible characters",
            );
        }
        for fine in ["a\tb\n", "a\r\nb\r\n", "café ✓ ☀\u{fe0f}"] {
            let mut look = tiny();
            with_file(&mut look, "widgets/ann/x.svg", fine);
            assert_eq!(errors_of(&look), "", "{fine:?}");
        }
        for title in ["Ti\u{202e}ny", "Ti\u{85}ny", "Ti\u{2029}ny", "\u{3164}", "\u{ad}", "\u{2800}", "Tiny\u{e0041}"] {
            refused(|l| l.title = title.into(), "'title' has control or invisible characters");
        }
        refused(|l| l.title = " \u{fe0f}".into(), "'title' is missing");
        refused(|l| l.description = "two\nlines".into(), "'description' has control or invisible characters");
        refused(|l| l.tags = vec!["a\u{200d}b".into()], "the tag");
    }

    #[test]
    fn look_refuses_marker_lines_of_every_kind() {
        for (key, line) in [
            ("widgets/ann/meter.luau", installed::MARKER),
            ("preset.toml", "# rsblook: installed by Astur Settings."),
            ("preset.css", "/* rsblook: anything */"),
            ("widgets/ann/x.svg", "<!-- rsblook: x -->"),
        ] {
            let mut look = tiny();
            let text = format!("{}\n{line}\n", look.files.get(key).map_or("<svg/>", String::as_str));
            with_file(&mut look, key, &text);
            let errors = errors_of(&look);
            assert!(errors.contains(&format!("{key}: a line starts like the line install adds")), "{key}: {errors}");
        }
        // Not at the start of a line: only text.
        let mut look = tiny();
        with_file(&mut look, "widgets/ann/x.svg", "<svg><!-- a --><desc> -- rsblook: no</desc></svg>");
        assert_eq!(errors_of(&look), "");
    }

    #[test]
    fn look_field_caps() {
        refused(|l| l.title = "x".repeat(33), "the title is longer than 32");
        refused(|l| l.title = "  ".into(), "'title' is missing");
        refused(|l| l.description = "x".repeat(201), "the description is longer than 200");
        refused(|l| l.tags = vec!["a".into(), "b".into(), "c".into(), "d".into()], "at most 3 tags");
        refused(|l| l.tags = vec!["x".repeat(21)], "is over 20 characters");
        refused(|l| _ = l.widgets.insert("ann/meter".into(), "x".repeat(141)), "the [widgets] line for ann/meter");
        let mut look = tiny();
        look.title = "é".repeat(32);
        let preset = PRESET.replace("\"Tiny\"", &format!("\"{}\"", look.title));
        with_file(&mut look, "preset.toml", &preset);
        assert_eq!(errors_of(&look), "", "characters, not bytes");
    }

    #[test]
    fn look_widget_summaries_match_the_luau_files() {
        refused(|l| l.widgets.clear(), "[widgets] needs \"ann/meter\"");
        refused(|l| _ = l.widgets.insert("ann/meter".into(), " ".into()), "the [widgets] line for ann/meter is empty");
        refused(|l| _ = l.widgets.insert("ann/meter".into(), "a\u{202e}b".into()), "the [widgets] line for ann/meter");
        refused(|l| _ = l.widgets.insert("ann/other".into(), "x".into()), "[widgets] names 'ann/other'");
        // An SVG is not a widget: it needs no line.
        let mut look = tiny();
        with_file(&mut look, "widgets/ann/icon.svg", "<svg/>");
        assert_eq!(errors_of(&look), "");
    }

    #[test]
    fn look_zones_name_builtins_or_own_widgets() {
        for zone in ["\"weather\"", "\"me/weather\"", "\"ann/missing\"", "\"ann\""] {
            let preset = PRESET.replace("\"clock\"", zone);
            refused(|l| with_file(l, "preset.toml", &preset), "is not a built-in widget or one of this look's own");
        }
        let preset = PRESET.replace("\"clock\"", "\"clock#utc\", \"ann/meter#two\", \"cpu\"");
        let mut look = tiny();
        with_file(&mut look, "preset.toml", &preset);
        assert_eq!(errors_of(&look), "");
    }

    #[test]
    fn look_widget_tables_name_builtins_or_own_widgets() {
        for table in ["[widget.\"me/weather\"]", "[widget.weather]", "[widget.\"bob/meter#x\"]"] {
            let preset = format!("{PRESET}\n{table}\nx = 1\n");
            refused(|l| with_file(l, "preset.toml", &preset), "is not a built-in widget or one of this look's own");
        }
        let preset = format!("{PRESET}\n[widget.\"clock#utc\"]\nx = 1\n[widget.\"ann/meter#b\"]\ny = 2\n");
        let mut look = tiny();
        with_file(&mut look, "preset.toml", &preset);
        assert_eq!(errors_of(&look), "");
        // The preset must read clean as a preset.
        refused(|l| with_file(l, "preset.toml", "[[bar]\n"), "preset.toml: line 1:");
    }

    #[test]
    fn look_has_one_bar() {
        let two = PRESET.replace("[[bar]]", "[[bar]]\nposition = \"bottom\"\n\n[[bar]]");
        refused(|l| with_file(l, "preset.toml", &two), "preset.toml: a look has one [[bar]]");
    }

    #[test]
    fn look_about_title_matches_the_title() {
        refused(
            |l| with_file(l, "preset.toml", &PRESET.replace("title = \"Tiny\"", "title = \"Other\"")),
            "[about] title \"Other\" is not the look's title \"Tiny\"",
        );
        refused(|l| with_file(l, "preset.toml", &PRESET.replace("title = \"Tiny\"\n", "")), "[about] needs 'title'");
        // Written as an escape, so the file itself holds only plain text.
        for (from, to) in [("A tiny bar.", "x\\u202e"), ("\"Accent\"", "\"A\\u200bB\"")] {
            refused(
                |l| with_file(l, "preset.toml", &PRESET.replace(from, to)),
                "[about] has control or invisible characters",
            );
        }
        let no_about = PRESET.split("[about]").next().unwrap();
        refused(|l| with_file(l, "preset.toml", no_about), "the preset has no [about] table");
        // The gallery could not read this one and would show the look under its id.
        refused(|l| with_file(l, "preset.toml", &PRESET.replace("schemes", "shemes")), "shemes");
    }

    #[test]
    fn look_css_refuses_url_import_and_what_the_parser_reports() {
        for (css, why) in [
            ("@import \"colors.css\";\nbar { color: red; }", "url(), @import and escaped at-rules are not allowed"),
            ("bar { background-image: url(x.png); }", "url(), @import"),
            ("bar { color: red; }\n/* url(https://example.com) */", "url(), @import"),
            ("/* @IMPORT */ bar {}", "url(), @import"),
            ("bar { color: red; ", "line 1: "),
            ("@x;\nbar {}", "line 1: unsupported at-rule '@x'"),
            ("bar {}\nbar { colour: red; }", "line 2: "),
        ] {
            refused(|l| with_file(l, "preset.css", css), &format!("preset.css: {why}"));
        }
    }

    #[test]
    fn look_css_refuses_escaped_import_and_font_faces() {
        refused(|l| with_file(l, "preset.css", "@\\69mport \"x.css\";\nbar {}"), "escaped at-rules are not allowed");
        refused(
            |l| with_file(l, "preset.css", "@font-face { font-family: X; src: url(x.ttf); }\nbar {}"),
            "preset.css: @font-face is not allowed",
        );
    }

    #[test]
    fn look_svg_refuses_external_href_and_entities() {
        for svg in [
            "<svg><image href=\"file:///C:/x.png\"/></svg>",
            "<svg><use xlink:href='other.svg#a'/></svg>",
            "<svg><use HREF = \"x\"/></svg>",
            "<svg><a href=#x/></svg>",
            "<!DOCTYPE svg [<!ENTITY x SYSTEM \"file:///c:/x\">]><svg>&x;</svg>",
            "<!entity x>",
        ] {
            refused(|l| with_file(l, "widgets/ann/i.svg", svg), "widgets/ann/i.svg: ");
        }
        let mut look = tiny();
        // The DOCTYPE drawing programs write.
        let svg = "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<svg><use href=\"#a\"/><use xlink:href = '#b'/></svg>";
        with_file(&mut look, "widgets/ann/i.svg", svg);
        assert_eq!(errors_of(&look), "");
    }

    #[test]
    fn look_permissions_one_plain_table() {
        let wrap = |p: &str| {
            format!("local rsb = require(\"@rsb\")\nreturn rsb.widget {{\n\t{p}\n\tsetup = function() end,\n}}\n")
        };
        assert_eq!(permissions_text(&wrap("")).unwrap(), "{}");
        assert_eq!(
            permissions_text(&wrap(
                "permissions = {\n\t\texec = { {\"tasklist\", \"/fo\", \"csv\"} },\n\t\tnet = { \"api.x.org\" },\n\t},"
            ))
            .unwrap(),
            "{ exec = { {\"tasklist\", \"/fo\", \"csv\"} }, net = { \"api.x.org\" }, }"
        );
        assert_eq!(permissions_text("local p_permissions_x = 1 permissions={}").unwrap(), "{}");
        // In a string, a brace or `--` is only text.
        let quoted = "{ file = { \"~/}\", '~/{' }, exec = { { \"powercfg\", \"--help\" } } }";
        assert_eq!(permissions_text(&format!("permissions = {quoted}, x = {{}}")).unwrap(), quoted);
        for (src, why) in [
            (wrap("permissions = { read = { \"media\" } },\n-- permissions"), "more than once"),
            (wrap("permissions = perms,"), "one table"),
            (wrap("permissions = { read = { \"media\" } -- comment\n},"), "no comments"),
            (wrap("permissions = { read = (function() return {} end)() },"), "may hold only"),
            ("permissions = { read = { \"media\" }".to_string(), "not closed"),
            (wrap("permissions = { file = { \"~/a.txt\\\\b\" } },"), "may hold only"),
        ] {
            let e = permissions_text(&src).unwrap_err();
            assert!(e.contains(why), "{src}: {e}");
        }
        refused(
            |l| with_file(l, "widgets/ann/meter.luau", &wrap("permissions = x,")),
            "widgets/ann/meter.luau: write permissions as one table",
        );
    }

    #[test]
    fn look_refuses_option_exec_and_ipv6() {
        let e = permissions_text("permissions = { exec = { \"$option:exec\" } }").unwrap_err();
        assert_eq!(e, "looks can't use $option entries");
        let e = permissions_text("permissions = { file = { \"~/}\" }, exec = { \"$option:exec\" } }").unwrap_err();
        assert_eq!(e, "looks can't use $option entries", "a quoted brace does not end the table");
        let e = permissions_text(r#"permissions = { file = { "\"}}" }, exec = { "$option:exec" } }"#).unwrap_err();
        assert!(e.contains("may hold only"), "nor does an escaped quote: {e}");
        let e = permissions_text("permissions = { net = { \"[::1]:3000\" } }").unwrap_err();
        assert!(e.contains("may hold only"), "{e}");
        assert!(permissions_text("permissions = { net = { \"192.168.1.10\" } }").is_ok(), "IPv4 is written plainly");
    }
}
