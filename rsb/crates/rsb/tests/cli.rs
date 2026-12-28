//! The real binary: `rsb render` with misbehaving widgets, exit codes as
//! cmd.exe reports them, eject and types, and (through the desktop lock)
//! a running bar answering every command over its pipe.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_rsb");

fn scratch(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch folder can be made");
    dir
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// rsb with its own pipe name, so no test ever reaches a real bar.
fn rsb(tag: &str) -> Command {
    let mut c = Command::new(EXE);
    c.env("RSB_TEST_TAG", tag);
    c
}

fn run(c: &mut Command) -> (i32, String, String) {
    let out = c.output().expect("rsb starts");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const HOG: &str = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n    setup = function()\n        while true do end\n        return rsb.text \"never\"\n    end,\n}\n";
const DENIED: &str = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n    setup = function()\n        rsb.task.spawn(function()\n            rsb.http.get(\"https://example.com/\")\n        end)\n        return rsb.text \"denied\"\n    end,\n}\n";

#[test]
fn render_with_a_runaway_and_a_denied_widget_exits_zero_with_both_plates_in_the_log() {
    let dir = scratch("plates");
    let (cfg, logs) = (dir.join("cfg"), dir.join("logs"));
    write(&cfg, "widgets/hog.luau", HOG);
    write(&cfg, "widgets/denied.luau", DENIED);
    write(
        &cfg,
        "bar.toml",
        "config_version = 1\n[[bar]]\nleft = [\"hog\", \"denied\"]\ncenter = [\"clock\"]\nright = [\"cpu\"]\n",
    );
    let png = dir.join("plates.png");
    let (code, stdout, stderr) = run(rsb("plates")
        .args(["render", "--out"])
        .arg(&png)
        .args(["--wait-ms", "900", "--config-dir"])
        .arg(&cfg)
        .arg("--log-dir")
        .arg(&logs));
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(std::fs::metadata(&png).is_ok_and(|m| m.len() > 1000), "a picture was written");
    let log = std::fs::read_to_string(logs.join("rsb.log")).unwrap();
    let hog =
        log.lines().find(|l| l.contains("plate on hog:")).unwrap_or_else(|| panic!("no hog plate in the log:\n{log}"));
    assert!(hog.contains("STOPPED - hog ran over"), "{hog}");
    let denied =
        log.lines().find(|l| l.contains("plate on denied:")).unwrap_or_else(|| panic!("no denied plate:\n{log}"));
    assert!(denied.contains("PERMISSION - denied needs net:example.com"), "{denied}");
    assert!(stdout.contains("plate: hog:") && stdout.contains("plate: denied:"), "{stdout}");
    assert!(log.contains("plate on hog") && !log.contains("panicked"), "no panic reached the log");
}

/// Runs a `.cmd` file with `cmd /d /c` and returns `name=code` pairs, so the
/// exit codes are the ones `%ERRORLEVEL%` shows a person.
fn errorlevels(dir: &Path, tag: &str, lines: &[(&str, String)]) -> Vec<(String, i32)> {
    let mut script = String::from("@echo off\r\n");
    for (name, args) in lines {
        script.push_str(&format!("\"{EXE}\" {args} >nul 2>nul\r\necho {name}=%ERRORLEVEL%\r\n"));
    }
    let file = dir.join("codes.cmd");
    std::fs::write(&file, script).unwrap();
    let out = Command::new("cmd").args(["/d", "/c"]).arg(&file).env("RSB_TEST_TAG", tag).output().expect("cmd runs");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .filter_map(|(n, c)| Some((n.to_string(), c.trim().parse().ok()?)))
        .collect()
}

#[test]
fn exit_codes_are_the_ones_cmd_exe_reports() {
    let dir = scratch("codes");
    let (cfg, logs) = (dir.join("cfg"), dir.join("logs"));
    let dirs = format!("--config-dir \"{}\" --log-dir \"{}\"", cfg.display(), logs.display());
    let lines: Vec<(&str, String)> = vec![
        ("help", "--help".into()),
        ("version", "--version".into()),
        ("unknown", "frobnicate".into()),
        ("badflag", "--nonsense".into()),
        ("noconfigdir", "--config-dir".into()),
        ("reload", format!("reload {dirs}")),
        ("quit", format!("quit {dirs}")),
        ("toggle", format!("toggle {dirs}")),
        ("status", format!("status {dirs}")),
        ("statusbad", format!("status --yaml {dirs}")),
        ("statusjson", format!("status --json {dirs}")),
        ("trigger", format!("trigger deploy {dirs}")),
        ("badtrigger", "trigger Bad!".into()),
        ("badjson", "trigger deploy {nope".into()),
        ("ejectnone", format!("eject nothing {dirs}")),
        ("eject", format!("eject clock {dirs}")),
        ("ejectagain", format!("eject clock {dirs}")),
        ("ejectusage", format!("eject {dirs}")),
        ("types", format!("types {dirs}")),
        ("rendernoout", format!("render {dirs}")),
        ("renderpreset", format!("render --out \"{}\" --preset nope {dirs}", dir.join("x.png").display())),
        ("render", format!("render --out \"{}\" --wait-ms 100 {dirs}", dir.join("ok.png").display())),
        ("settingsnone", format!("settings {dirs}")),
        ("settingstypo", format!("settings gett {dirs}")),
        ("settingsschema", format!("settings schema {dirs}")),
        ("settingswidgets", format!("settings widgets {dirs}")),
        ("settingsnoval", format!("settings set preset {dirs}")),
        ("settingsnew", format!("settings schema --contract 9 {dirs}")),
        ("settingsflag", format!("settings get --dry-run {dirs}")),
        ("inspectstyle", format!("inspect --style {dirs}")),
        ("inspectdepth", format!("inspect --depth 99 {dirs}")),
        ("inspectname", format!("inspect \"Bad Name\" {dirs}")),
    ];
    let got = errorlevels(&dir, "codes", &lines);
    let get = |n: &str| got.iter().find(|(name, _)| name == n).map(|(_, c)| *c);
    let expected = [
        ("help", 0),
        ("version", 0),
        ("unknown", 2),
        ("badflag", 2),
        ("noconfigdir", 2),
        ("reload", 3),
        ("quit", 3),
        ("toggle", 3),
        ("status", 3),
        ("statusbad", 2),
        ("statusjson", 3),
        ("trigger", 3),
        ("badtrigger", 2),
        ("badjson", 2),
        ("ejectnone", 1),
        ("eject", 0),
        ("ejectagain", 1),
        ("ejectusage", 2),
        ("types", 0),
        ("rendernoout", 2),
        ("renderpreset", 1),
        ("render", 0),
        ("settingsnone", 2),
        ("settingstypo", 2),
        ("settingsschema", 0),
        ("settingswidgets", 0),
        ("settingsnoval", 2),
        ("settingsnew", 2),
        ("settingsflag", 2),
        ("inspectstyle", 2),
        ("inspectdepth", 2),
        ("inspectname", 2),
    ];
    for (name, code) in expected {
        assert_eq!(get(name), Some(code), "{name}: all codes {got:?}");
    }
    assert!(cfg.join("widgets/clock.luau").is_file(), "eject wrote the widget");
    assert!(cfg.join("types/rsb.d.luau").is_file() && cfg.join(".luaurc").is_file());
    assert!(dir.join("ok.png").is_file());
    assert!(!cfg.join("bar.toml").exists(), "render and the commands never run the first-run setup");
}

#[test]
fn help_names_every_command_and_the_hidden_flags_stay_out_of_it() {
    let (code, out, _) = run(rsb("help").arg("--help"));
    assert_eq!(code, 0);
    for word in [
        "reload",
        "quit",
        "toggle",
        "status",
        "trigger",
        "eject",
        "types",
        "render",
        "settings get",
        "settings presets",
        "settings preview",
        "settings widgets",
        "settings schema",
        "settings set",
        "settings unset",
        "settings move",
        "settings add",
        "settings remove",
        "settings change",
        "settings undo",
        "settings restore",
        "settings log",
        "inspect",
        "--config-dir",
        "--log-dir",
    ] {
        assert!(out.contains(word), "{word} missing from the help");
    }
    for hidden in ["--seconds", "--no-reserve", "--stats-out", "--fake-services", "--test-offscreen", "--simulate"] {
        assert!(!out.contains(hidden), "{hidden} must stay hidden");
    }
    let (code, out, _) = run(rsb("help").arg("--version"));
    assert_eq!((code, out.trim()), (0, concat!("rsb ", env!("CARGO_PKG_VERSION"))));
}

/// One line of JSON on stdout: the reply as a caller reads it.
fn json_line(out: &str) -> serde_json::Value {
    assert_eq!(out.trim_end().lines().count(), 1, "one line: {out:?}");
    assert!(out.is_ascii(), "ascii only: {out:?}");
    serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

#[test]
fn a_settings_mistake_prints_one_line_of_json_and_the_message_on_stderr() {
    let dir = scratch("settings-usage");
    let dirs = [
        "--config-dir".to_string(),
        dir.join("cfg").display().to_string(),
        "--log-dir".into(),
        dir.join("logs").display().to_string(),
    ];
    let (code, out, err) = run(rsb("su").args(["settings", "gett"]).args(&dirs));
    assert_eq!(code, 2);
    let v = json_line(&out);
    assert_eq!(
        (v["ok"].clone(), v["contract"].clone(), v["error"]["code"].clone()),
        (false.into(), 1.into(), "bad_usage".into())
    );
    assert!(v["error"]["message"].as_str().unwrap().contains("did you mean 'get'?"), "{v}");
    assert!(err.starts_with("rsb: unknown settings command 'gett'; did you mean 'get'?"), "{err}");
    let (code, out, _) = run(rsb("su").args(["settings", "move", "clock", "main"]).args(&dirs));
    assert_eq!(code, 2);
    let v = json_line(&out);
    assert_eq!(
        v["error"]["next"],
        "usage: rsb settings move <widget> <bar>.<zone>[:<index>] [--from BAR[.ZONE[:INDEX]]]"
    );
    let (code, out, _) = run(rsb("su").args(["settings", "schema", "--contract", "7"]).args(&dirs));
    assert_eq!(code, 2);
    assert_eq!(json_line(&out)["error"]["code"], "contract_too_new");
    let (code, out, _) =
        run(rsb("su").args(["settings", "preview", "glas", "--cache-dir"]).arg(dir.join("cache")).args(&dirs));
    assert_eq!(code, 2);
    let v = json_line(&out);
    assert_eq!(v["error"]["code"], "unknown_preset");
    assert!(v["error"]["message"].as_str().unwrap().contains("did you mean 'glass'?"), "{v}");
    assert!(!dir.join("cfg").exists(), "a refused request creates nothing");
}

#[test]
fn a_change_file_that_is_not_json_or_is_too_large_is_refused_before_anything_is_read() {
    let dir = scratch("settings-change");
    write(&dir, "plan.json", "{nope");
    write(&dir, "big.json", &format!("{{\"changes\":[],\"pad\":\"{}\"}}", "x".repeat(70_000)));
    let cfg = dir.join("cfg");
    let run_change = |file: &str| {
        run(rsb("sc")
            .args(["settings", "change"])
            .arg(dir.join(file))
            .arg("--config-dir")
            .arg(&cfg)
            .arg("--log-dir")
            .arg(dir.join("logs")))
    };
    let (code, out, _) = run_change("plan.json");
    assert_eq!(code, 2);
    assert_eq!(json_line(&out)["error"]["code"], "bad_json");
    let (code, out, _) = run_change("big.json");
    assert_eq!(code, 2);
    assert!(json_line(&out)["error"]["message"].as_str().unwrap().contains("65536"), "{out}");
    let (code, out, _) = run_change("missing.json");
    assert_eq!(code, 2);
    assert_eq!(json_line(&out)["error"]["code"], "bad_usage");
    assert!(!cfg.exists());
}

#[test]
fn settings_schema_and_widgets_answer_with_no_bar_and_no_config_folder() {
    let dir = scratch("settings-read");
    let cfg = dir.join("cfg");
    let call = |verb: &str| {
        run(rsb("sr").args(["settings", verb, "--config-dir"]).arg(&cfg).arg("--log-dir").arg(dir.join("logs")))
    };
    let (code, out, _) = call("schema");
    assert_eq!(code, 0);
    let v = json_line(&out);
    assert_eq!((v["kind"].clone(), v["ok"].clone()), ("schema".into(), true.into()));
    let keys: Vec<&str> = v["keys"].as_array().unwrap().iter().map(|k| k["key"].as_str().unwrap()).collect();
    assert!(keys.contains(&"preset") && keys.contains(&"color.accent"), "{keys:?}");
    let (code, out, _) = call("widgets");
    assert_eq!(code, 0, "{out}");
    let v = json_line(&out);
    assert_eq!(v["kind"], "widgets");
    assert_eq!(v["failed"], serde_json::json!([]), "{v}");
    let names: Vec<&str> = v["widgets"].as_array().unwrap().iter().map(|w| w["name"].as_str().unwrap()).collect();
    for built_in in ["clock", "cpu", "dashboard", "power", "text", "workspaces"] {
        assert!(names.contains(&built_in), "{built_in} in {names:?}");
    }
    let power = v["widgets"].as_array().unwrap().iter().find(|w| w["name"] == "power").unwrap();
    assert_eq!((power["visible"].clone(), power["opens"].clone()), (false.into(), serde_json::json!(["power"])));
    assert!(!cfg.exists(), "reading creates nothing");
}

#[test]
fn eject_copies_a_builtin_and_its_helpers_and_never_overwrites() {
    let dir = scratch("eject");
    let (code, out, _) = run(rsb("eject").args(["eject", "text", "--config-dir"]).arg(&dir));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("copied widgets\\text.luau") && out.contains("widgets\\lib\\cmdline.luau"), "{out}");
    write(&dir, "widgets/text.luau", "mine");
    let (code, _, err) = run(rsb("eject").args(["eject", "text", "--config-dir"]).arg(&dir));
    assert_eq!(code, 1);
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("widgets/text.luau")).unwrap(), "mine");
    let (code, _, err) = run(rsb("eject").args(["eject", "../etc", "--config-dir"]).arg(&dir));
    assert_eq!(code, 1);
    assert!(err.contains("built-in widgets: "), "{err}");
}

#[test]
fn render_draws_the_default_bar_with_sample_values() {
    let dir = scratch("render");
    let png = dir.join("default.png");
    let (code, out, err) = run(rsb("render")
        .args(["render", "--out"])
        .arg(&png)
        .args(["--width", "1200", "--theme", "light", "--log-dir"])
        .arg(dir.join("logs"))
        .arg("--config-dir")
        .arg(dir.join("none")));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("1200x36 px") && out.contains("0 plates"), "{out}");
    let bytes = std::fs::read(&png).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert!(!dir.join("none").exists(), "render never creates the config folder");
}

/// `rsb render` (with `--no-io` when asked) of a config made of `files`;
/// returns stdout, the log text and the picture's size in bytes.
fn render_with(tag: &str, files: &[(&str, &str)], no_io: bool) -> (String, String, u64) {
    let dir = scratch(tag);
    let (cfg, logs, png) = (dir.join("cfg"), dir.join("logs"), dir.join("x.png"));
    for (rel, text) in files {
        write(&cfg, rel, text);
    }
    let mut c = rsb(tag);
    c.args(["render", "--out"])
        .arg(&png)
        .args(["--wait-ms", "900", "--config-dir"])
        .arg(&cfg)
        .arg("--log-dir")
        .arg(&logs);
    if no_io {
        c.arg("--no-io");
    }
    let (code, out, err) = run(&mut c);
    assert_eq!(code, 0, "{out} {err}");
    let size = std::fs::metadata(&png).map_or(0, |m| m.len());
    (out, std::fs::read_to_string(logs.join("rsb.log")).unwrap_or_default(), size)
}

const WHOAMI: &str = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n    permissions = { exec = { \"whoami\" } },\n    setup = function()\n        local shown = rsb.state(\"waiting\")\n        rsb.task.spawn(function()\n            local r = rsb.exec.run({ \"whoami\" })\n            shown.value = if r.ok then \"ran\" else \"offline\"\n            rsb.log.info(\"whoami \" .. shown.value .. \": \" .. (r.error or \"\"))\n        end)\n        return rsb.text { text = function() return shown.value end }\n    end,\n}\n";

#[test]
fn render_no_io_draws_without_running_programs() {
    let (out, log, size) = render_with(
        "noio-exec",
        &[("widgets/whoami.luau", WHOAMI), ("bar.toml", "config_version = 1\n[[bar]]\nleft = [\"whoami\"]\n")],
        true,
    );
    assert!(size > 1000, "a picture was written: {out}");
    assert!(out.contains("0 plates"), "{out}");
    assert!(log.contains("whoami offline: access denied"), "the program was refused softly:\n{log}");
    assert!(!log.contains("whoami ran") && !log.contains("PERMISSION"), "{log}");
}

#[test]
fn render_no_io_draws_a_looks_svg() {
    let dir = scratch("noio-svg-elsewhere");
    let elsewhere = dir.join("dot.svg");
    let dot =
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"12\" r=\"8\"/></svg>";
    std::fs::write(&elsewhere, dot).unwrap();
    let elsewhere = elsewhere.to_string_lossy().replace('\\', "/");
    // Its own SVG, and one it declares elsewhere: only the own one may draw.
    let badge = format!(
        "local rsb = require(\"@rsb\")\nreturn rsb.widget {{\n    permissions = {{ file = {{ \"{elsewhere}\" }} }},\n    setup = function()\n        return rsb.row {{ rsb.image {{ src = \"badge.svg\" }}, rsb.icon {{ svg = \"{elsewhere}\" }} }}\n    end,\n}}\n"
    );
    let files = [
        ("widgets/page011/badge.luau", badge.as_str()),
        ("widgets/page011/badge.svg", dot),
        ("bar.toml", "config_version = 1\n[[bar]]\nleft = [\"page011/badge\"]\n"),
    ];
    let failed = |log: &str| log.lines().filter(|l| l.contains("an image could not be loaded")).count();
    let (out, log, _) = render_with("noio-svg-normal", &files, false);
    assert_eq!(failed(&log), 0, "both draw with I/O: {out}\n{log}");
    let (out, log, size) = render_with("noio-svg", &files, true);
    assert!(size > 1000 && out.contains("0 plates"), "{out}\n{log}");
    assert_eq!(failed(&log), 1, "one is refused:\n{log}");
    let own = badge.replace(&format!(", rsb.icon {{ svg = \"{elsewhere}\" }}"), "");
    assert_ne!(own, badge);
    let (_, own_log, _) =
        render_with("noio-svg-own", &[("widgets/page011/badge.luau", &own), files[1], files[2]], true);
    assert_eq!(failed(&own_log), 0, "and not its own:\n{own_log}");
    assert!(log.contains("an image could not be loaded: not permitted"), "{log}");
}

/// Renders `cfg` and returns stdout and the log text.
fn render_config(tag: &str, files: &[(&str, &str)]) -> (String, String) {
    let dir = scratch(tag);
    let (cfg, logs) = (dir.join("cfg"), dir.join("logs"));
    std::fs::create_dir_all(&cfg).unwrap();
    for (rel, text) in files {
        write(&cfg, rel, text);
    }
    let (code, out, err) = run(rsb(tag)
        .args(["render", "--out"])
        .arg(dir.join("x.png"))
        .args(["--wait-ms", "300", "--config-dir"])
        .arg(&cfg)
        .arg("--log-dir")
        .arg(&logs));
    assert_eq!(code, 0, "{out} {err}");
    (out, std::fs::read_to_string(logs.join("rsb.log")).unwrap_or_default())
}

#[test]
fn a_bad_colour_in_a_custom_property_shows_one_plate_pointing_at_the_users_line() {
    let (out, log) = render_config("badvar", &[("style.css", ":root { --accent: #ggg; }\n")]);
    assert!(out.contains("1 plate)"), "{out}");
    let plate = out.lines().find(|l| l.starts_with("plate: bar:")).unwrap_or_else(|| panic!("{out}"));
    assert!(plate.contains("style.css:1:9 --accent:") && plate.contains("the preset uses it for"), "{plate}");
    assert!(!plate.contains("preset.css"), "the plate names only the user's file: {plate}");
    assert!(!log.contains("preset.css:"), "{log}");
}

#[test]
fn several_problems_say_how_many_more_the_log_holds_and_the_log_holds_them() {
    let (out, log) = render_config(
        "moreplates",
        &[
            ("style.css", "bar { colr: red; backround: blue }\n"),
            (
                "bar.toml",
                "config_version = 1\n[[bar]]\nleft = [\"clock\"]\n[widget.clock]\nformat = 5\nfromat = \"HH\"\n",
            ),
        ],
    );
    let plate = out.lines().find(|l| l.starts_with("plate: bar:")).unwrap_or_else(|| panic!("{out}"));
    assert!(plate.contains("more, see log"), "{plate}");
    // Every problem the plate counts is a line in the log.
    assert!(log.contains("unknown property 'colr'") && log.contains("unknown property 'backround'"), "{log}");
    let format =
        log.lines().find(|l| l.contains("option 'format' of widget 'clock'")).unwrap_or_else(|| panic!("{log}"));
    assert!(format.contains("WARN") && format.contains("bar.toml:5:"), "{format}");
    let typo = log.lines().find(|l| l.contains("unknown option 'fromat'")).unwrap_or_else(|| panic!("{log}"));
    assert!(typo.contains("WARN") && typo.contains("bar.toml:6:"), "{typo}");
}

/// The studio look drawn as the showcase and the gallery draw it: deny-all
/// I/O, a fixed clock and a 2.5 s wait (mid-second, so the per-second system
/// samples land the same way each run). Every widget reads only what it
/// declares, so nothing stops on a permission.
#[test]
fn render_of_studio_has_no_permission_stops() {
    const ID: &str = "page011-studio";
    let look = rsb_core::look::parse(STUDIO).expect("the studio fixture");
    let dir = scratch("studio");
    let (cfg, logs, png) = (dir.join("cfg"), dir.join("logs"), dir.join("studio.png"));
    for (rel, text) in look.installed_files() {
        write(&cfg, &rel, text);
    }
    let (code, out, err) = run(rsb("studio")
        .arg("--config-dir")
        .arg(&cfg)
        .arg("--log-dir")
        .arg(&logs)
        .args(["render", "--preset", ID, "--no-io", "--now", "2026-11-25T11:10:00", "--wait-ms", "2500", "--out"])
        .arg(&png));
    assert_eq!(code, 0, "{out} {err}");
    assert!(std::fs::metadata(&png).is_ok_and(|m| m.len() > 1000), "a picture was written");
    let log = std::fs::read_to_string(logs.join("rsb.log")).unwrap_or_default();
    assert!(!out.contains("PERMISSION") && !log.contains("PERMISSION"), "{out}\n{log}");
}

/// Starts a bar that stops itself after `seconds`, offscreen and without
/// reserving screen space.
fn start_bar(dir: &Path, tag: &str, seconds: u32) -> Child {
    rsb(tag)
        .arg("--config-dir")
        .arg(dir.join("cfg"))
        .arg("--log-dir")
        .arg(dir.join("logs"))
        .arg("--stats-out")
        .arg(dir.join("stats.jsonl"))
        .args(["--no-reserve", "--test-offscreen", "--fake-services", "--seconds", &seconds.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the bar starts")
}

fn wait_for_status(tag: &str) -> String {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let (code, out, _) = run(rsb(tag).args(["status", "--json"]));
        if code == 0 {
            return out;
        }
        assert!(Instant::now() < until, "the bar never answered (last code {code})");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "shows a window: run through the desktop lock"]
fn a_running_bar_answers_every_command_and_stops_cleanly() {
    let dir = scratch("live");
    let tag = format!("cli-live-{}", std::process::id());
    let mut bar = start_bar(&dir, &tag, 60);
    let status = wait_for_status(&tag);
    let (code, table, _) = run(rsb(&tag).arg("status"));
    assert_eq!(code, 0);
    assert!(table.contains("WIDGET") && table.contains("running for") && !table.contains('{'), "{table}");
    let v: serde_json::Value = serde_json::from_str(status.trim()).expect("status is one line of JSON");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["bars"][0]["name"], "main");
    assert_eq!(v["bars"][0]["render"], "ok");
    assert_eq!(v["widgets"].as_array().map(Vec::len), Some(12), "the default bar has twelve widgets: {status}");
    assert!(v["services"].is_array() && v["memory"]["private_mb"].as_f64().unwrap_or(0.0) > 1.0, "{status}");
    assert!(v["widgets"].as_array().unwrap().iter().all(|w| w["state"] == "running"), "{status}");

    // Every command and its exit code.
    let ask = |args: &[&str]| run(rsb(&tag).args(args));
    assert_eq!(ask(&["trigger", "deploy", "{\"ok\":true}"]).0, 0);
    assert_eq!(ask(&["toggle"]).1.trim(), "hidden");
    assert_eq!(ask(&["toggle"]).1.trim(), "shown");
    assert_eq!(ask(&["toggle", "main"]).1.trim(), "hidden");
    assert_eq!(ask(&["toggle", "main"]).1.trim(), "shown");
    let (code, _, err) = ask(&["toggle", "nope"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("no bar named 'nope'"), "{err}");
    assert_eq!(ask(&["reload"]).0, 0);
    // The same commands as cmd.exe reports them.
    let live = errorlevels(
        &dir,
        &tag,
        &[
            ("status", "status".into()),
            ("reload", "reload".into()),
            ("toggle", "toggle".into()),
            ("untoggle", "toggle".into()),
            ("toggleunknown", "toggle nope".into()),
            ("again", "--config-dir x --log-dir y".into()),
        ],
    );
    let want = [("status", 0), ("reload", 0), ("toggle", 0), ("untoggle", 0), ("toggleunknown", 1), ("again", 0)];
    for (name, code) in want {
        assert_eq!(live.iter().find(|(n, _)| n == name).map(|(_, c)| *c), Some(code), "{name}: {live:?}");
    }
    // A second `rsb` run is told the bar is already running and exits 0.
    let (code, out, _) = run(rsb(&tag).arg("--config-dir").arg(dir.join("cfg")).arg("--log-dir").arg(dir.join("logs")));
    assert_eq!((code, out.trim()), (0, "rsb is already running"));

    // The pipe's DACL, read back from the live pipe: this user only.
    let name = rsb_app::pipe::pipe_name_tagged(Some(&tag)).unwrap();
    let sddl = rsb_app::pipe::read_back_sddl(&name).unwrap();
    let sid = rsb_app::pipe::current_sid().unwrap();
    assert_eq!(sddl, rsb_services::canonical_dacl(&format!("D:P(A;;FA;;;{sid})")).unwrap());

    let (code, out, _) = ask(&["quit"]);
    assert_eq!((code, out.trim()), (0, "stopping"));
    let until = Instant::now() + Duration::from_secs(10);
    let exit = loop {
        if let Some(s) = bar.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < until, "the bar did not stop after quit");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(exit.code(), Some(0));
    assert_eq!(ask(&["status"]).0, 3, "no bar is running any more");
    let log = std::fs::read_to_string(dir.join("logs/rsb.log")).unwrap();
    assert!(log.contains("rsb stopped (code 0)"), "{log}");
    let stats = std::fs::read_to_string(dir.join("stats.jsonl")).unwrap();
    assert!(
        stats.lines().last().is_some_and(|l| l.contains("\"event\":\"exit\"") && l.contains("\"code\":0")),
        "{stats}"
    );
    // A real run has no fake services, so no service_command line; the work area is read at start and at register.
    assert!(stats.contains("\"event\":\"workarea\"") && stats.contains("\"when\":\"start\""), "{stats}");
    assert!(!stats.contains("\"event\":\"service_command\""), "{stats}");
}

// ---------------------------------------------------------------- install --check
//
// Every check runs with its own RSB_LOOKS_DIR, config and log folders, and
// starts the Low-integrity sandbox child. Under cargo the child stays inside
// cargo's job, so it runs without the UI limits.

const STUDIO: &str = include_str!("looks/page011-studio.rsblook");

/// `rsb install --check <file> [extra]` with its own folders under `dir`:
/// (exit code, the JSON line, stderr).
fn check_look(dir: &Path, file: &Path, extra: &[&str]) -> (i32, serde_json::Value, String) {
    let (code, out, err) = run(rsb("look")
        .env("RSB_LOOKS_DIR", dir.join("looks"))
        .args(["install", "--check"])
        .arg(file)
        .args(extra)
        .arg("--config-dir")
        .arg(dir.join("cfg"))
        .arg("--log-dir")
        .arg(dir.join("logs")));
    (code, json_line(&out), err)
}

/// A look by Ann with one widget, `ann/meter`, whose source is `meter`.
fn tiny_look(meter: &str) -> String {
    format!(
        "rsblook = 1\nid = \"ann-tiny\"\ntitle = \"Tiny\"\nauthor = \"Ann\"\ndescription = \"A tiny bar.\"\ntags = [\"widgets\"]\n\n[widgets]\n\"ann/meter\" = \"A meter.\"\n\n[files]\n\"preset.toml\" = '''\n[[bar]]\nleft = [\"ann/meter\"]\ncenter = []\nright = [\"clock\"]\n\n[about]\ntitle = \"Tiny\"\ndescription = \"A tiny bar.\"\nschemes = [\"dark\", \"light\"]\ntune = [{{ var = \"accent\", label = \"Accent\" }}]\n'''\n\"preset.css\" = '''bar {{ background: #000; }}\n'''\n\"widgets/ann/meter.luau\" = '''{meter}'''\n"
    )
}

/// The folder under `dir` a check keeps the copy with `hash` in.
fn saved_in(dir: &Path, hash: &serde_json::Value) -> PathBuf {
    let hex = hash.as_str().unwrap().strip_prefix("sha256:").unwrap();
    assert_eq!(hex.len(), 64);
    dir.join("looks").join(&hex[..32])
}

/// The whole reply, which Settings' own tests read too. `RSB_BLESS=1`
/// rewrites it; docs\settings.md describes it.
#[test]
fn install_check_reports_the_studio_sample() {
    let dir = scratch("look-studio");
    let file = dir.join("page011-studio.rsblook");
    std::fs::write(&file, STUDIO).unwrap();
    let (code, mut v, err) = check_look(&dir, &file, &[]);
    assert_eq!(code, 0, "{v}\n{err}");
    // The pictures were copied out to where a Low process cannot change them.
    let folder = saved_in(&dir, &v["hash"]).join("previews");
    for p in v["previews"].as_array_mut().unwrap() {
        let name = format!("{}-1440.png", p["theme"].as_str().unwrap());
        assert_eq!(PathBuf::from(p["path"].as_str().unwrap()), folder.join(&name));
        assert!(folder.join(&name).is_file(), "{name}");
        p["path"] = format!("C:\\looks\\{name}").into();
    }
    v["hash"] = format!("sha256:{}", "0".repeat(64)).into();
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden").join("look_check.json");
    if std::env::var_os("RSB_BLESS").is_some() {
        std::fs::write(&golden, serde_json::to_string_pretty(&v).unwrap() + "\n").unwrap();
    }
    let want: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&golden).unwrap()).unwrap();
    assert_eq!(v, want);
}

#[test]
fn install_check_saves_the_bytes_it_checked() {
    let dir = scratch("look-saves");
    let file = dir.join("studio.rsblook");
    std::fs::write(&file, STUDIO).unwrap();
    std::fs::write(format!("{}:Zone.Identifier", file.display()), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    let (code, v, err) = check_look(&dir, &file, &["--theme", "dark", "--width", "800"]);
    assert_eq!(code, 0, "{v}\n{err}");
    assert_eq!(v["downloaded"], true);
    let saved = saved_in(&dir, &v["hash"]);
    assert_eq!(std::fs::read(saved.join("source.rsblook")).unwrap(), STUDIO.as_bytes());
    let check: serde_json::Value = serde_json::from_slice(&std::fs::read(saved.join("check.json")).unwrap()).unwrap();
    let declared = serde_json::json!({"read": ["media"], "control": ["media"]});
    assert_eq!(check, serde_json::json!({"widgets": {"page011/nowplaying": declared, "page011/sysgraph": {}}}));
    assert_eq!(v["previews"].as_array().unwrap().len(), 1);
    // Changing the file after the check leaves the checked copy as it was.
    std::fs::write(&file, STUDIO.replace("Studio", "Stolen")).unwrap();
    assert_eq!(std::fs::read(saved.join("source.rsblook")).unwrap(), STUDIO.as_bytes());
}

#[test]
fn install_check_finds_the_conflicts_install_would() {
    let dir = scratch("look-conflict");
    let file = sample_look(&dir, "page011-studio.rsblook");
    write(&dir.join("cfg"), "widgets/page011/mine.luau", "return 1\n");
    let (code, v, _) = check_look(&dir, &file, &[]);
    assert_eq!((code, v["error"]["code"].as_str()), (1, Some("look_conflict")), "{v}");
}

#[test]
fn install_gives_a_widget_only_what_was_approved() {
    let dir = scratch("look-approve");
    let meter = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n\tpermissions = { exec = { {\"tasklist\", \"/fo\", \"csv\"}, \"cmd\" }, read = { \"media\" } },\n\tsetup = function() return rsb.text(\"m\") end,\n}\n";
    let file = dir.join("tiny.rsblook");
    std::fs::write(&file, tiny_look(meter)).unwrap();
    let (hash, _) = checked_hash("look-approve", &dir, &file);
    let (tasklist, manifest) = (r#"exec:["tasklist","/fo","csv"]"#, dir.join("cfg").join("installed.json"));
    let install = |items: &[&str], developer: bool| {
        let approve: Vec<String> = items.iter().map(|i| format!("ann/meter={i}")).collect();
        let mut args = vec!["install", hash.as_str()];
        args.extend(approve.iter().flat_map(|a| ["--approve", a.as_str()]));
        args.extend(developer.then_some("--developer"));
        look_cmd("look-approve", &dir, &args)
    };
    let given = || {
        let m: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        m["looks"]["ann-tiny"]["widgets"]["ann/meter"].clone()
    };
    let (code, v) = install(&["exec:cmd"], false);
    assert_eq!((code, v["error"]["code"].as_str()), (2, Some("bad_value")), "{v}");
    assert!(!dir.join("cfg").exists(), "nothing is written");
    assert_eq!(install(&["read:media", tasklist], false).0, 0);
    assert_eq!(given(), serde_json::json!({"approved": [tasklist, "read:media"], "developer": []}));
    assert_eq!(install(&["exec:cmd"], true).0, 0);
    assert_eq!(given(), serde_json::json!({"approved": ["exec:cmd"], "developer": ["exec:cmd"]}));
}

#[test]
fn two_checks_of_one_look_at_once_both_succeed() {
    let dir = scratch("look-twice");
    let file = dir.join("studio.rsblook");
    std::fs::write(&file, STUDIO).unwrap();
    let start = || {
        rsb("look-twice")
            .env("RSB_LOOKS_DIR", dir.join("looks"))
            .args(["install", "--check"])
            .arg(&file)
            .arg("--config-dir")
            .arg(dir.join("cfg"))
            .arg("--log-dir")
            .arg(dir.join("logs"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (start(), start());
    for child in [a, b] {
        let out = child.wait_with_output().unwrap();
        let line = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{line}\n{}", String::from_utf8_lossy(&out.stderr));
        let v = json_line(&line);
        assert_eq!(v["previews"].as_array().unwrap().len(), 2, "{v}");
    }
}

#[test]
fn install_check_refuses_a_bad_look() {
    let dir = scratch("look-bad");
    let meter = "local rsb = require(\"@rsb\")\nreturn rsb.widget { setup = function() return rsb.text(\"m\") end }\n";
    let file = dir.join("bad.rsblook");
    std::fs::write(&file, tiny_look(meter).replace("id = \"ann-tiny\"", "id = \"bob-tiny\"")).unwrap();
    let (code, v, err) = check_look(&dir, &file, &[]);
    assert_eq!(code, 1, "{v}");
    assert_eq!((v["ok"].clone(), v["error"]["code"].clone()), (false.into(), "bad_look".into()));
    assert_eq!(v["error"]["message"], "id must start with 'ann-'");
    assert!(err.starts_with("rsb: id must start with 'ann-'"), "{err}");
    std::fs::write(&file, "hello").unwrap();
    let (code, v, _) = check_look(&dir, &file, &[]);
    assert_eq!((code, v["error"]["code"].as_str()), (1, Some("bad_look")));
    assert!(!dir.join("looks").exists(), "nothing is saved for a bad look");
}

#[test]
fn install_check_refuses_a_stream_path() {
    let dir = scratch("look-stream");
    let file = dir.join("studio.rsblook");
    std::fs::write(&file, STUDIO).unwrap();
    for path in [PathBuf::from(format!("{}:Zone.Identifier", file.display())), PathBuf::from("NUL")] {
        let (code, v, _) = check_look(&dir, &path, &[]);
        assert_eq!((code, v["error"]["code"].as_str()), (2, Some("bad_usage")), "{}: {v}", path.display());
    }
    assert!(!dir.join("looks").exists(), "nothing is saved");
}

#[test]
fn install_check_refuses_a_widget_that_reads_what_it_does_not_declare() {
    let dir = scratch("look-undeclared");
    let meter = "local rsb = require(\"@rsb\")\nreturn rsb.widget {\n\tsetup = function()\n\t\treturn rsb.text(rsb.services.window.title or \"\")\n\tend,\n}\n";
    let file = dir.join("reads.rsblook");
    std::fs::write(&file, tiny_look(meter)).unwrap();
    let (code, v, _) = check_look(&dir, &file, &[]);
    assert_eq!((code, v["error"]["code"].as_str()), (1, Some("bad_look")), "{v}");
    assert_eq!(v["error"]["message"], "PERMISSION - ann/meter needs read:window; add it to permissions");
}

/// `rsb install` and `rsb uninstall` on a scratch config folder, with
/// `RSB_LOOKS_DIR` in the scratch folder too, so no test reaches the user's.
fn look_cmd(tag: &str, dir: &Path, args: &[&str]) -> (i32, serde_json::Value) {
    let (code, out, _) = run(rsb(tag)
        .env("RSB_LOOKS_DIR", dir.join("looks"))
        .args(args)
        .arg("--config-dir")
        .arg(dir.join("cfg"))
        .arg("--log-dir")
        .arg(dir.join("logs")));
    (code, json_line(&out))
}

#[test]
fn install_and_uninstall_refuse_what_they_cannot_find() {
    let dir = scratch("look-refusals");
    let (code, v) = look_cmd("look-refusals", &dir, &["uninstall", "page011-studio"]);
    assert_eq!((code, v["error"]["code"].as_str()), (2, Some("not_installed")), "{v}");
    let (code, v) = look_cmd("look-refusals", &dir, &["install", "sha256:not-a-hash"]);
    assert_eq!((code, v["error"]["code"].as_str()), (2, Some("bad_usage")), "{v}");
    assert!(!dir.join("cfg").join("installed.json").exists());
}

/// A sample look, copied into the scratch folder.
fn sample_look(dir: &Path, name: &str) -> PathBuf {
    let to = dir.join(name);
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("looks").join(name), &to).unwrap();
    to
}

fn checked_hash(tag: &str, dir: &Path, file: &Path) -> (String, serde_json::Value) {
    let (code, v) = look_cmd(tag, dir, &["install", "--check", file.to_str().unwrap(), "--theme", "dark"]);
    assert_eq!(code, 0, "{v}");
    (v["hash"].as_str().unwrap().to_string(), v)
}

#[test]
fn install_never_reads_the_original_path() {
    let dir = scratch("look-original");
    let file = sample_look(&dir, "page011-studio.rsblook");
    let (hash, _) = checked_hash("look-original", &dir, &file);
    std::fs::remove_file(&file).unwrap();
    let (code, v) = look_cmd("look-original", &dir, &["install", &hash]);
    assert_eq!((code, v["kind"].as_str()), (0, Some("look_installed")), "{v}");
    assert!(dir.join("cfg").join("presets").join("page011-studio.toml").exists());
    assert!(dir.join("cfg").join("installed.json").exists());
}

#[test]
fn install_refuses_a_changed_saved_copy() {
    let dir = scratch("look-changed");
    let file = sample_look(&dir, "page011-studio.rsblook");
    let (hash, _) = checked_hash("look-changed", &dir, &file);
    let saved = saved_in(&dir, &hash.clone().into()).join("source.rsblook");
    let mut bytes = std::fs::read(&saved).unwrap();
    bytes.extend_from_slice(b"\n# changed\n");
    std::fs::write(&saved, bytes).unwrap();
    let (code, v) = look_cmd("look-changed", &dir, &["install", &hash]);
    assert_eq!((code, v["error"]["code"].as_str()), (1, Some("file_changed")), "{v}");
    assert!(!dir.join("cfg").join("installed.json").exists());
}

#[test]
fn check_reports_an_installed_look_as_same_or_not() {
    let dir = scratch("look-same");
    let file = sample_look(&dir, "page011-studio.rsblook");
    let (hash, v) = checked_hash("look-same", &dir, &file);
    assert_eq!(v["installed"], serde_json::Value::Null, "{v}");
    assert_eq!(look_cmd("look-same", &dir, &["install", &hash]).0, 0);
    let (_, v) = checked_hash("look-same", &dir, &file);
    assert_eq!(v["installed"], serde_json::json!({"same": true, "title": "Studio", "edited": false}), "{v}");
    let widget = dir.join("cfg").join("widgets").join("page011").join("sysgraph.luau");
    let changed = std::fs::read_to_string(&widget).unwrap() + "-- mine\n";
    std::fs::write(&widget, changed).unwrap();
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("\n# a new version\n");
    std::fs::write(&file, text).unwrap();
    let (_, v) = checked_hash("look-same", &dir, &file);
    assert_eq!(v["installed"], serde_json::json!({"same": false, "title": "Studio", "edited": true}), "{v}");
    let (code, v) = look_cmd("look-same", &dir, &["uninstall", "page011-studio"]);
    assert_eq!((code, v["error"]["code"].as_str()), (1, Some("file_changed")), "{v}");
    let (code, v) = look_cmd("look-same", &dir, &["uninstall", "page011-studio", "--force"]);
    assert_eq!((code, v["kind"].as_str()), (0, Some("look_removed")), "{v}");
}
