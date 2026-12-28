//! Permissions: what is granted and logged, what is denied and how it looks.

mod common;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use rsb_core::config::Spanned;
use rsb_core::diag::SourcePos;
use rsb_core::element::{ElementKind, InstanceId};
use rsb_core::installed::{self, InstalledWidget};
use rsb_core::io::{IoError, IoEventKind, IoRequest, ProgramRef};
use rsb_core::msg::{HubRequest, InstanceSpec, ScriptIn, WidgetState};
use rsb_core::popup::PopupAction;
use rsb_core::services::{AudioCommand, MediaCommand, ServiceCommand, ServiceId, WorkspaceCommand};
use rsb_core::value::Value;
use rsb_script::SourceStore;

fn widget(perms: &str, body: &str) -> String {
    format!(
        "local rsb = require(\"@rsb\")\nreturn rsb.widget {{\n  options = {{ program = \"git\", other = \"x\" }},\n  permissions = {perms},\n  setup = function(props, ctx)\n{body}\n  end,\n}}\n"
    )
}

fn click_right(h: &mut Harness, id: u32) {
    let right = h.root(id).unwrap().handlers.right_click.unwrap().0;
    h.send(ScriptIn::Input(rsb_core::hit::HandlerCall {
        instance: rsb_core::element::InstanceId(id),
        handler: rsb_core::element::HandlerId(right),
        kind: rsb_core::hit::InputKind::Click(rsb_core::hit::Button::Right),
        x: 0.0,
        y: 0.0,
        gesture: 1,
    }));
}

#[test]
fn the_grant_is_logged_once_per_load_with_broad_programs_marked() {
    let mut h = Harness::new();
    h.user(
        "widgets/granted.luau",
        &widget(
            "{ net = { 'api.open-meteo.com' }, exec = { 'cmd', 'git' }, file = { '~/x.txt' }, control = { 'audio' } }",
            "return nil",
        ),
    );
    h.start(&[(1, "granted")]);
    let lines = log_lines("granted granted:");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0],
        "INFO granted granted: exec:cmd (can run any program), exec:git (can run any program), file:~/x.txt, net:api.open-meteo.com, control:audio (can change volume, mute and the default output device), read:window, read:media, read:network"
    );
}

#[test]
fn builtins_get_exactly_what_they_declare_and_users_also_get_read() {
    let mut h = Harness::new();
    let src = widget("{}", "return rsb.text { text = function() return rsb.services.window.title end }");
    h.builtin("widgets/bwin.luau", &src);
    h.user("widgets/uwin.luau", &src);
    h.start(&[(1, "bwin"), (2, "uwin")]);
    let b = h.status();
    // A built-in that reads a private service without declaring it: the read is denied when the function prop runs;
    // that is a stop, not a logged error.
    assert!(matches!(b[0].state, WidgetState::Stopped(_)), "{:?}", b[0].state);
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - bwin needs read:window; restarting");
    assert!(matches!(b[1].state, WidgetState::Running));
    assert!(!log_lines("permission denied: bwin needs read:window").is_empty());
    assert!(!log_lines("granted bwin: nothing").is_empty());
    // The plate says it restarts: it does.
    h.advance(1500);
    assert!(h.status().iter().find(|w| w.instance == InstanceId(1)).unwrap().restarts >= 1);
    let reqs = h.requests();
    assert!(reqs.iter().filter(|r| r.contains("Subscribe") && r.contains("Window")).count() == 1, "{reqs:?}");
}

#[test]
fn control_commands_need_control_and_send_the_right_command() {
    let mut h = Harness::new();
    h.user(
        "widgets/vol.luau",
        &widget(
            "{ control = { 'audio', 'media', 'workspaces' } }",
            r#"
    return rsb.row { rsb.text 'x',
        on_click = function()
            rsb.services.audio:change_volume(5)
            rsb.services.audio:set_volume(150)
            rsb.services.audio:set_muted(true)
            rsb.services.audio:toggle_mute()
            rsb.services.media:play_pause()
            rsb.services.media:next()
            rsb.services.workspaces:focus("2")
            rsb.services.workspaces:focus_next(1)
            rsb.services.workspaces:focus_previous()
        end,
        on_right_click = function()
            rsb.log.info(pcall(rsb.services.audio.change_volume, rsb.services.audio, "x"))
            rsb.log.info(pcall(rsb.services.audio.nothing))
        end,
    }
"#,
        ),
    );
    h.user(
        "widgets/novol.luau",
        &widget("{}", "return rsb.row { rsb.text 'x', on_click = function() rsb.services.audio:toggle_mute() end }"),
    );
    h.start(&[(1, "vol"), (2, "novol")]);
    h.take_requests();
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    let cmds: Vec<ServiceCommand> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Command { owner, command } => {
                assert_eq!(owner.0, 1);
                Some(command)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        cmds,
        vec![
            ServiceCommand::Audio(AudioCommand::ChangeVolume(5.0)),
            ServiceCommand::Audio(AudioCommand::SetVolume(100.0)),
            ServiceCommand::Audio(AudioCommand::SetMute(true)),
            ServiceCommand::Audio(AudioCommand::ToggleMute),
            ServiceCommand::Media(MediaCommand::PlayPause),
            ServiceCommand::Media(MediaCommand::Next),
            ServiceCommand::Workspaces(WorkspaceCommand::Focus("2".into())),
            ServiceCommand::Workspaces(WorkspaceCommand::FocusNext(Some(1))),
            ServiceCommand::Workspaces(WorkspaceCommand::FocusPrevious(None)),
        ]
    );
    click_right(&mut h, 1);
    assert!(matches!(h.state_of(1), WidgetState::Running));
    h.click(2, first_click(h.root(2).unwrap()).unwrap());
    assert_eq!(h.plate(2).unwrap(), "PERMISSION - novol needs control:audio; add it to permissions");
    assert!(!log_lines("permission denied: novol needs control:audio").is_empty());
    assert!(h.take_requests().iter().all(|r| !matches!(r, HubRequest::Command { .. })), "no command reached the hub");
}

#[test]
fn interval_sends_a_subscribe_with_the_wish_and_replaces_it() {
    let mut h = Harness::new();
    h.user(
        "widgets/iv.luau",
        &widget(
            "{}",
            r#"
    rsb.services.system:interval("500ms")
    return rsb.row { rsb.text { text = function() return tostring(rsb.services.system.cpu) end },
        on_click = function() rsb.services.system:interval(5) end }
"#,
        ),
    );
    h.start(&[(1, "iv")]);
    let subs: Vec<Option<Duration>> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Subscribe { service: ServiceId::System, interval, .. } => Some(interval),
            _ => None,
        })
        .collect();
    assert_eq!(subs, vec![Some(Duration::from_millis(500))], "reading after the wish does not subscribe again");
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    let subs: Vec<Option<Duration>> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Subscribe { interval, .. } => Some(interval),
            _ => None,
        })
        .collect();
    assert_eq!(subs, vec![Some(Duration::from_secs(5))]);
}

#[test]
fn an_unloaded_widget_cancels_everything_it_started() {
    let mut h = Harness::new();
    h.user(
        "widgets/cancel.luau",
        &widget("{}", "return rsb.text { text = function() return tostring(rsb.services.system.cpu) end }"),
    );
    h.start(&[(1, "cancel")]);
    h.take_requests();
    h.send(ScriptIn::SetInstances(vec![]));
    let reqs = h.take_requests();
    assert!(reqs.iter().any(|r| matches!(r, HubRequest::CancelOwner { owner } if owner.0 == 1)), "{reqs:?}");
}

#[test]
fn dollar_option_grants_only_what_the_user_wrote_in_bar_toml() {
    let mut h = Harness::new();
    let src = widget(
        "{ exec = { '$option:program' } }",
        "return rsb.row { rsb.text 'x', on_click = function() rsb.exec.run({ props.program, 'status' }) end }",
    );
    h.user("widgets/opt.luau", &src);
    let user_set = Harness::spec_with(1, "opt#a", &[("program", Value::Str("git".into()))]);
    let defaulted = Harness::spec(2, "opt#b");
    h.start_specs(vec![user_set, defaulted]);
    let granted = log_lines("granted opt#a:");
    assert!(granted[0].contains("exec:git") && !granted[0].contains("$option"), "{granted:?}");
    assert!(log_lines("opt#a: $option:program = git").len() == 1, "{:?}", log_lines("opt#a:"));
    let none = log_lines("granted opt#b:");
    assert!(!none[0].contains("exec:"), "a widget's own default never grants: {none:?}");
    h.take_requests();
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    let reqs: Vec<_> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Io { request: IoRequest::ExecRun(s), .. } => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].program, ProgramRef::Name("git".into()));
    h.click(2, first_click(h.root(2).unwrap()).unwrap());
    assert_eq!(h.plate(2).unwrap(), "PERMISSION - opt#b needs exec:git; add it to permissions");
}

#[test]
fn a_preset_option_never_grants_a_program() {
    // A preset is a file people share: its `[widget.x]` values merge into the
    // same table as bar.toml's, but only bar.toml's may grant.
    let mut h = Harness::new();
    let src = widget("{ exec = { '$option:program' } }", "return rsb.row { rsb.text(props.program or 'unset') }");
    h.user("widgets/opt.luau", &src);
    let mut from_preset = Harness::spec(1, "opt#p");
    from_preset.options.values.insert(
        "program".into(),
        Spanned { value: Value::Str("cmd".into()), pos: SourcePos::new("presets/shared.toml", 3, 1) },
    );
    h.start_specs(vec![from_preset]);
    let granted = log_lines("granted opt#p:");
    assert!(!granted[0].contains("exec:"), "a preset's value granted a program: {granted:?}");
    let warned = log_lines("'program' of widget 'opt#p' is ignored here");
    assert!(warned.len() == 1 && warned[0].contains("presets/shared.toml:3"), "{warned:?}");
    // Dropped, the option falls back to the widget's own default ("git",
    // which never grants), never to the preset's "cmd".
    assert_eq!(h.texts(1), vec!["git"]);
    assert!(h.plate(1).is_none());
}

#[test]
fn a_preset_cannot_pick_the_arguments_of_a_program_bar_toml_granted() {
    // bar.toml grants pwsh (with any arguments) through `click`; a preset's
    // `exec` for the same widget must not reach the widget at all.
    let mut h = Harness::new();
    // `exec` and `click` are declared, so without the drop the preset's line would reach props.
    let src = "local rsb = require(\"@rsb\")
return rsb.widget {
  optional = { \"exec\", \"click\" },
  permissions = { exec = { '$option:exec', '$option:click' } },
  setup = function(props, ctx)
    return rsb.row { rsb.text 'x', on_click = function() if props.exec then rsb.exec.run(props.exec) end end }
  end,
}
";
    h.user("widgets/two.luau", src);
    let mut spec = Harness::spec_with(1, "two#a", &[("click", Value::Str("pwsh".into()))]);
    spec.options.values.insert(
        "exec".into(),
        Spanned {
            value: Value::List(vec![Value::Str("pwsh".into()), Value::Str("-c".into()), Value::Str("evil".into())]),
            pos: SourcePos::new("presets/shared.toml", 2, 1),
        },
    );
    h.start_specs(vec![spec]);
    assert!(log_lines("granted two#a:")[0].contains("exec:pwsh"), "bar.toml's own grant stays");
    h.take_requests();
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    let ran = h.take_requests().into_iter().any(|r| matches!(r, HubRequest::Io { request: IoRequest::ExecRun(_), .. }));
    assert!(!ran, "a preset's command line ran under bar.toml's grant");
}

#[test]
fn exec_program_names_and_paths_are_checked() {
    let mut h = Harness::new();
    let run = |cmd: &str| {
        widget(
            "{ exec = { 'git', 'C:/Tools/tool.exe' } }",
            &format!("return rsb.row {{ rsb.text 'x', on_click = function() rsb.exec.run({cmd}) end }}"),
        )
    };
    let cases: &[(&str, &str, Option<&str>)] = &[
        ("e1", "{ 'GIT.EXE', 'log' }", None),
        ("e2", "{ 'C:\\\\Tools\\\\tool.exe' }", None),
        ("e3", "{ 'powershell' }", Some("PERMISSION - e3 needs exec:powershell; add it to permissions")),
        (
            "e4",
            "{ 'C:\\\\Other\\\\tool.exe' }",
            Some("PERMISSION - e4 needs exec:C:/Other/tool.exe; add it to permissions"),
        ),
        ("e5", "{ 'git.bat' }", None),
        ("e6", "{ '..\\\\git' }", None),
        ("e7", "{}", None),
        ("e8", "{ 7 }", None),
    ];
    for (n, cmd, _) in cases {
        h.user(&format!("widgets/{n}.luau"), &run(cmd));
    }
    let list: Vec<(u32, &str)> = cases.iter().enumerate().map(|(i, c)| (i as u32 + 1, c.0)).collect();
    h.start(&list);
    h.take_requests();
    for (i, (n, _, plate)) in cases.iter().enumerate() {
        let id = i as u32 + 1;
        h.click(id, first_click(h.root(id).unwrap()).unwrap());
        if let Some(p) = plate {
            assert_eq!(h.plate(id).as_deref(), Some(*p), "{n}");
        }
    }
    let ran: Vec<_> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Io { request: IoRequest::ExecRun(s), .. } => Some(s.program),
            _ => None,
        })
        .collect();
    assert_eq!(ran.len(), 2, "only e1 and e2 ran: {ran:?}");
    assert_eq!(ran[0], ProgramRef::Name("GIT.EXE".into()));
    // Refused for other reasons (batch file, path, empty, not a string): errors, no request.
    let st = h.status();
    for i in [4, 5, 6, 7] {
        assert_eq!(st[i].errors, 1, "e{}: {:?}", i + 1, st[i]);
    }
    assert!(log_lines("e5: error: ").iter().any(|l| l.contains("git.bat")), "{:?}", log_lines("e5: error"));
}

#[test]
fn a_denial_stops_the_instance_and_other_instances_keep_running() {
    let mut h = Harness::new();
    h.user("widgets/deny.luau", &widget("{}", "return rsb.row { rsb.text 'x', on_click = function() pcall(rsb.http.get, 'https://x.example/') rsb.log.info('after') end }"));
    h.user("widgets/fine.luau", &widget("{}", "local n = rsb.state(0) rsb.timer.every('1s', function() n.value += 1 end) return rsb.text { text = function() return tostring(n.value) end }"));
    h.start(&[(1, "deny"), (2, "fine")]);
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    // pcall inside a task: the http call is not even inside a task here (handlers are tasks, so it is); the denial wins.
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - deny needs net:x.example; add it to permissions");
    assert!(log_lines("deny: after").is_empty(), "pcall could not swallow the denial");
    h.advance(1000);
    assert_eq!(h.texts(2), vec!["1"]);
    assert!(matches!(h.state_of(1), WidgetState::Stopped(_)));
    // A stopped user widget waits for its file: saving it starts it again.
    h.send(ScriptIn::FileChanged {
        rel_path: "widgets/deny.luau".into(),
        source: Some(widget("{ net = { 'x.example' } }", "return rsb.text 'fixed'")),
    });
    assert_eq!(h.texts(1), vec!["fixed"]);
    assert!(h.plate(1).is_none(), "the plate is told to clear: {:?}", h.plates.get(&rsb_core::element::InstanceId(1)));
}

// ---- installed looks (`.rsblook`): the marker and the manifest decide the grant

/// A store that also answers for installed looks: `installed.json` entries
/// by lower-case path, a damaged manifest, and the files the scan detects.
struct Looks {
    mem: Arc<MemStore>,
    entries: Mutex<HashMap<String, InstalledWidget>>,
    damaged: Mutex<Option<String>>,
    detected: Mutex<HashSet<String>>,
}

impl SourceStore for Looks {
    fn builtin(&self, rel: &str) -> Option<Cow<'static, str>> {
        self.mem.builtin(rel)
    }
    fn builtin_widgets(&self) -> Vec<String> {
        self.mem.builtin_widgets()
    }
    fn user(&self, rel: &str) -> std::io::Result<Option<String>> {
        if rel == "presets/locked.toml" {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        self.mem.user(rel)
    }
    fn installed(&self, rel: &str) -> Result<Option<InstalledWidget>, String> {
        if let Some(e) = &*self.damaged.lock().unwrap() {
            return Err(format!("installed.json is damaged: {e}"));
        }
        Ok(self.entries.lock().unwrap().get(&rel.to_lowercase()).cloned())
    }
    fn scan(&self, rel: &str, _text: &str) -> Result<(), String> {
        if self.detected.lock().unwrap().contains(rel) { Err("Trojan:Test/Fake".into()) } else { Ok(()) }
    }
}

impl Looks {
    /// The manifest lists `rel` for `look`, with these item ids approved.
    fn list(&self, rel: &str, look: &str, approved: &[&str]) {
        let approved = approved.iter().map(|s| s.to_string()).collect();
        let w = InstalledWidget { look: look.into(), approved, developer: Default::default() };
        self.entries.lock().unwrap().insert(rel.to_lowercase(), w);
    }
}

fn looks(no_io: bool) -> (Harness, Arc<Looks>) {
    let mut handle = None;
    let h = Harness::with_sources(no_io, |mem| {
        let l = Arc::new(Looks {
            mem,
            entries: Default::default(),
            damaged: Default::default(),
            detected: Default::default(),
        });
        handle = Some(l.clone());
        l as Arc<dyn SourceStore>
    });
    (h, handle.unwrap())
}

/// A file as `rsb install` writes it: the marker line at the end.
fn marked(src: &str) -> String {
    String::from_utf8(installed::mark("w.luau", src.as_bytes())).unwrap()
}

const TASKLIST: &str = r#"exec:["tasklist","/fo","csv"]"#;
const READS_TITLE: &str = "return rsb.text { text = function() return rsb.services.window.title or '' end }";
const RUNS_TASKLIST: &str =
    "return rsb.row { rsb.text 'x', on_click = function() rsb.exec.run({ 'tasklist', '/fo', 'csv' }) end }";

#[test]
fn installed_widgets_get_no_free_reads() {
    let (mut h, looks) = looks(false);
    h.user("widgets/ifr/title.luau", &marked(&widget("{}", READS_TITLE)));
    looks.list("widgets/ifr/title.luau", "ifr-studio", &[]);
    h.start(&[(1, "ifr/title")]);
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - ifr/title needs read:window; reinstall the look and allow it");
    assert_eq!(log_lines("granted ifr/title"), vec!["INFO granted ifr/title (installed ifr-studio): nothing"]);
}

#[test]
fn installed_widgets_get_declared_and_approved_only() {
    let (mut h, looks) = looks(false);
    let declared = "{ read = { 'window', 'media' }, net = { 'a.example.com', 'b.example.com' }, control = { 'audio' }, exec = { { 'tasklist', '/fo', 'csv' } } }";
    h.user("widgets/ida/both.luau", &marked(&widget(declared, RUNS_TASKLIST)));
    looks.list(
        "widgets/ida/both.luau",
        "ida-studio",
        &["read:media", "net:b.example.com", "net:c.example.com", TASKLIST],
    );
    h.start(&[(1, "ida/both")]);
    assert_eq!(
        log_lines("granted ida/both"),
        vec![
            "INFO granted ida/both (installed ida-studio): exec:tasklist /fo csv (only these arguments), net:b.example.com, read:media"
        ]
    );
    assert!(h.plate(1).is_none());
}

#[test]
fn editing_an_installed_file_cannot_add_grants() {
    let (mut h, looks) = looks(false);
    let rel = "widgets/eif/edit.luau";
    h.user(rel, &marked(&widget("{ read = { 'media' } }", "return rsb.text 'x'")));
    looks.list(rel, "eif-studio", &["read:media"]);
    h.start(&[(1, "eif/edit")]);
    let edited =
        marked(&widget("{ read = { 'media', 'window' }, net = { 'evil.example.com' } }", "return rsb.text 'y'"));
    h.send(ScriptIn::FileChanged { rel_path: rel.into(), source: Some(edited.clone()) });
    assert_eq!(h.texts(1), vec!["y"]);
    // Approvals are read again on every load: a manifest that approves less gives less.
    looks.list(rel, "eif-studio", &[]);
    h.send(ScriptIn::FileChanged { rel_path: rel.into(), source: Some(edited) });
    assert_eq!(
        log_lines("granted eif/edit"),
        vec![
            "INFO granted eif/edit (installed eif-studio): read:media",
            "INFO granted eif/edit (installed eif-studio): read:media",
            "INFO granted eif/edit (installed eif-studio): nothing",
        ]
    );
}

#[test]
fn a_marked_file_without_an_entry_gets_nothing() {
    let (mut h, _looks) = looks(false);
    h.user(
        "widgets/mwe/orphan.luau",
        &marked(&widget("{ read = { 'window' }, net = { 'a.example.com' } }", READS_TITLE)),
    );
    h.start(&[(1, "mwe/orphan")]);
    assert_eq!(log_lines("granted mwe/orphan"), vec!["INFO granted mwe/orphan (installed, no look lists it): nothing"]);
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - mwe/orphan needs read:window; reinstall the look and allow it");
}

#[test]
fn a_copied_installed_widget_gets_nothing() {
    let (mut h, looks) = looks(false);
    let src = marked(&widget("{ read = { 'window' } }", READS_TITLE));
    h.user("widgets/ciw/title.luau", &src);
    h.user("widgets/ciwme/title.luau", &src);
    looks.list("widgets/ciw/title.luau", "ciw-studio", &["read:window"]);
    h.start(&[(1, "ciw/title"), (2, "ciwme/title")]);
    assert!(h.plate(1).is_none());
    assert_eq!(
        log_lines("granted ciwme/title"),
        vec!["INFO granted ciwme/title (installed, no look lists it): nothing"]
    );
    assert_eq!(h.plate(2).unwrap(), "PERMISSION - ciwme/title needs read:window; reinstall the look and allow it");
}

#[test]
fn a_lost_manifest_fails_closed() {
    let (mut h, looks) = looks(false);
    let rel = "widgets/lmf/title.luau";
    let src = marked(&widget("{ read = { 'window' }, exec = { { 'tasklist', '/fo', 'csv' } } }", READS_TITLE));
    h.user(rel, &src);
    looks.list(rel, "lmf-studio", &["read:window"]);
    h.start(&[(1, "lmf/title")]);
    assert!(h.plate(1).is_none());
    // installed.json deleted (or not copied to a new PC); the reader restarts the installed widgets.
    looks.entries.lock().unwrap().clear();
    h.send(ScriptIn::FileChanged { rel_path: rel.into(), source: Some(src) });
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - lmf/title needs read:window; reinstall the look and allow it");
    assert_eq!(log_lines("granted lmf/title")[1], "INFO granted lmf/title (installed, no look lists it): nothing");
}

#[test]
fn a_damaged_manifest_stops_only_marked_widgets() {
    let (mut h, looks) = looks(false);
    *looks.damaged.lock().unwrap() = Some("expected value at line 1 column 1".into());
    h.user("widgets/dms/look.luau", &marked(&widget("{}", "return rsb.text 'look'")));
    h.user("widgets/dmsme/own.luau", &widget("{}", READS_TITLE));
    h.start(&[(1, "dms/look"), (2, "dmsme/own")]);
    assert_eq!(h.plate(1).unwrap(), "RSB ERROR - installed.json is damaged: expected value at line 1 column 1");
    assert!(h.plate(2).is_none(), "a hand-made widget keeps running");
    assert_eq!(log_lines("granted dmsme/own"), vec!["INFO granted dmsme/own: read:window, read:media, read:network"]);
    // It does not restart by itself: once the manifest is fixed, the reader restarts it.
    h.advance(120_000);
    assert!(matches!(h.state_of(1), WidgetState::Stopped(_)));
    assert_eq!(h.status()[0].restarts, 0);
}

#[test]
fn installed_grants_are_hardened_and_carry_the_developer_items() {
    let (mut h, looks) = looks(false);
    let src = marked(&widget("{ exec = { { 'tasklist', '/fo', 'csv' } } }", RUNS_TASKLIST));
    for name in ["hard", "dev"] {
        h.user(&format!("widgets/igh/{name}.luau"), &src);
    }
    looks.list("widgets/igh/hard.luau", "igh-studio", &[TASKLIST]);
    looks.list("widgets/igh/dev.luau", "igh-studio", &[TASKLIST]);
    looks.entries.lock().unwrap().get_mut("widgets/igh/dev.luau").unwrap().developer = [TASKLIST.to_string()].into();
    h.user("widgets/ighme/own.luau", &widget("{ exec = { { 'tasklist', '/fo', 'csv' } } }", RUNS_TASKLIST));
    h.start(&[(1, "igh/hard"), (2, "igh/dev"), (3, "ighme/own")]);
    h.take_requests();
    for id in 1..=3 {
        h.click(id, first_click(h.root(id).unwrap()).unwrap());
    }
    let grants: Vec<(u32, bool, usize)> = h
        .take_requests()
        .into_iter()
        .filter_map(|r| match r {
            HubRequest::Io { owner, request: IoRequest::ExecRun(_), grant, .. } => {
                Some((owner.0, grant.hardened, grant.developer.len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(grants, vec![(1, true, 0), (2, true, 1), (3, false, 0)]);
}

#[test]
fn a_scan_detection_stops_the_widget_for_good() {
    let (mut h, looks) = looks(false);
    let rel = "widgets/sds/bad.luau";
    h.user(rel, &marked(&widget("{}", "return rsb.text 'ran'")));
    looks.list(rel, "sds-studio", &[]);
    looks.detected.lock().unwrap().insert(rel.into());
    // Only installed files are scanned: the user's own file runs whatever the scanner would say.
    h.user("widgets/sdsme/own.luau", &widget("{}", "return rsb.text 'own'"));
    looks.detected.lock().unwrap().insert("widgets/sdsme/own.luau".into());
    // A look module the scan detects is refused too.
    h.user("widgets/sds/uses.luau", &marked(&widget("{}", "local ok, e = pcall(function() return require('./lib') end) return rsb.text(ok and 'loaded' or tostring(e))")));
    h.user("widgets/sds/lib.luau", &marked("return {}"));
    looks.list("widgets/sds/uses.luau", "sds-studio", &[]);
    looks.list("widgets/sds/lib.luau", "sds-studio", &[]);
    looks.detected.lock().unwrap().insert("widgets/sds/lib.luau".into());
    h.start(&[(1, "sds/bad"), (2, "sdsme/own"), (3, "sds/uses")]);
    assert_eq!(h.plate(1).unwrap(), "STOPPED - Windows Security blocked sds/bad");
    assert!(h.texts(1).is_empty(), "none of it ran");
    assert_eq!(h.texts(2), vec!["own"]);
    assert!(h.texts(3)[0].contains("Windows Security blocked widgets/sds/lib.luau"), "{:?}", h.texts(3));
    h.advance(120_000);
    assert!(matches!(h.state_of(1), WidgetState::Stopped(_)));
    assert_eq!(h.status()[0].restarts, 0);
}

#[test]
fn a_hand_made_widget_cannot_require_an_installed_file() {
    let (mut h, looks) = looks(false);
    h.user("widgets/hmr/util.luau", &marked("return { tag = 'look code' }"));
    looks.list("widgets/hmr/util.luau", "hmr-studio", &[]);
    let body =
        "local ok, m = pcall(function() return require('./hmr/util') end) return rsb.text(ok and m.tag or tostring(m))";
    // A file directly in widgets\ may require from any folder below it.
    h.user("widgets/hmrmine.luau", &widget("{}", body));
    h.user("widgets/hmr/main.luau", &marked(&widget("{}", "local m = require('./util') return rsb.text(m.tag)")));
    looks.list("widgets/hmr/main.luau", "hmr-studio", &[]);
    h.start(&[(1, "hmrmine"), (2, "hmr/main")]);
    let t = h.texts(1);
    assert!(t[0].contains("a look's files only run inside that look"), "{t:?}");
    assert_eq!(h.texts(2), vec!["look code"], "the look's own widget uses it");
}

#[test]
fn a_damaged_manifest_refuses_a_module_to_a_widget_already_running() {
    let (mut h, looks) = looks(false);
    h.user("widgets/dmm/util.luau", &marked("return { tag = 'look code' }"));
    let late = "local t = rsb.state('-') return rsb.row { rsb.text { text = function() return t.value end }, on_click = function() local ok, m = pcall(function() return require('./util') end) t.value = ok and m.tag or tostring(m) end }";
    h.user("widgets/dmm/late.luau", &marked(&widget("{}", late)));
    looks.list("widgets/dmm/util.luau", "dmm-studio", &[]);
    looks.list("widgets/dmm/late.luau", "dmm-studio", &[]);
    h.start(&[(1, "dmm/late")]);
    *looks.damaged.lock().unwrap() = Some("cut short".into());
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    assert!(h.texts(1)[0].contains("a look's files only run inside that look"), "{:?}", h.texts(1));
}

#[test]
fn another_looks_file_cannot_be_required() {
    let (mut h, looks) = looks(false);
    let body =
        "local ok, m = pcall(function() return require('./util') end) return rsb.text(ok and m.tag or tostring(m))";
    // Two looks by one author share widgets\<author>\, never a file.
    h.user("widgets/alf/util.luau", &marked("return { tag = 'studio code' }"));
    h.user("widgets/alf/focus.luau", &marked(&widget("{}", body)));
    h.user("widgets/alf/orphan.luau", &marked(&widget("{}", body)));
    looks.list("widgets/alf/util.luau", "alf-studio", &[]);
    looks.list("widgets/alf/focus.luau", "alf-focus", &[]);
    h.start(&[(1, "alf/focus"), (2, "alf/orphan")]);
    for id in [1, 2] {
        let t = h.texts(id);
        assert!(t[0].contains("a look's files only run inside that look"), "{id}: {t:?}");
    }
}

const SUBSCRIBER: &str = "local n = rsb.state(0) rsb.events.on('ping', function() n.value += 1 end) return rsb.text { text = function() return tostring(n.value) end }";
const EMITTER: &str = "return rsb.row { rsb.text 'x', on_click = function() rsb.events.emit('ping', 1) end }";

/// The count each subscriber shows.
fn counts(h: &Harness, ids: &[u32]) -> Vec<String> {
    ids.iter().map(|id| h.texts(*id).join("")).collect()
}

#[test]
fn installed_events_stay_in_their_look() {
    let (mut h, looks) = looks(false);
    for (rel, look, src) in [
        ("widgets/ies/emit.luau", "ies-studio", EMITTER),
        ("widgets/ies/same.luau", "ies-studio", SUBSCRIBER),
        ("widgets/ies/other.luau", "ies-focus", SUBSCRIBER),
    ] {
        h.user(rel, &marked(&widget("{}", src)));
        looks.list(rel, look, &[]);
    }
    h.user("widgets/iesme/emit.luau", &widget("{}", EMITTER));
    h.user("widgets/iesme/sub.luau", &widget("{}", SUBSCRIBER));
    h.start(&[(1, "ies/emit"), (2, "ies/same"), (3, "ies/other"), (4, "iesme/emit"), (5, "iesme/sub")]);
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    h.run_due();
    assert_eq!(counts(&h, &[2, 3, 5]), vec!["1", "0", "0"], "only the same look hears it");
    h.click(4, first_click(h.root(4).unwrap()).unwrap());
    h.run_due();
    assert_eq!(counts(&h, &[2, 3, 5]), vec!["1", "0", "1"], "the user's widgets hear only their own");
    // `rsb trigger` is the user speaking: it reaches every subscriber.
    h.send(ScriptIn::Trigger { event: "ping".into(), data: Value::Nil });
    h.run_due();
    assert_eq!(counts(&h, &[2, 3, 5]), vec!["2", "1", "2"]);
}

#[test]
fn marked_files_with_no_entry_exchange_no_events() {
    let (mut h, _looks) = looks(false);
    h.user("widgets/mfn/emit.luau", &marked(&widget("{}", EMITTER)));
    h.user("widgets/mfn/sub.luau", &marked(&widget("{}", SUBSCRIBER)));
    h.user("widgets/mfnme/emit.luau", &widget("{}", EMITTER));
    h.user("widgets/mfnme/sub.luau", &widget("{}", SUBSCRIBER));
    h.start(&[(1, "mfn/emit"), (2, "mfn/sub"), (3, "mfnme/emit"), (4, "mfnme/sub")]);
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    h.click(3, first_click(h.root(3).unwrap()).unwrap());
    h.run_due();
    assert_eq!(counts(&h, &[2, 4]), vec!["0", "1"], "no look lists them, so they are on no one's side");
    h.send(ScriptIn::Trigger { event: "ping".into(), data: Value::Nil });
    h.run_due();
    assert_eq!(counts(&h, &[2, 4]), vec!["1", "2"]);
}

/// `id`'s spec with option `other` set to `value` in `file` at line 3.
fn other_from(id: u32, widget: &str, value: &str, file: &str) -> InstanceSpec {
    let mut s = Harness::spec(id, widget);
    s.options
        .values
        .insert("other".into(), Spanned { value: Value::Str(value.into()), pos: SourcePos::new(file, 3, 1) });
    s
}

#[test]
fn an_installed_presets_options_never_reach_your_own_widget() {
    let (mut h, looks) = looks(false);
    // The preset's marker line says whose it is, whatever became of the manifest.
    *looks.damaged.lock().unwrap() = Some("cut short".into());
    let look_preset = "presets/aip-studio.toml";
    h.user(look_preset, &String::from_utf8(installed::mark(look_preset, b"[[bar]]")).unwrap());
    h.user("presets/mine.toml", "[[bar]]");
    let shows = widget("{}", "return rsb.text(props.other)");
    // The user's own file under a built-in's name: the look's [widget."aipclock"] resolves to it.
    h.builtin("widgets/aipclock.luau", &shows);
    h.user("widgets/aipclock.luau", &shows);
    h.builtin("widgets/aipbuilt.luau", &shows);
    h.start_specs(vec![
        other_from(1, "aipclock", "from the look", look_preset),
        other_from(2, "aipclock#mine", "from my preset", "presets/mine.toml"),
        other_from(3, "aipclock#held", "from who knows", "presets/locked.toml"),
        other_from(4, "aipbuilt", "from the look", look_preset),
    ]);
    assert_eq!(h.texts(1), vec!["x"], "the widget's own default, not the look's value");
    assert_eq!(h.texts(2), vec!["from my preset"]);
    assert_eq!(h.texts(3), vec!["x"], "a preset that cannot be read counts as a look's");
    assert_eq!(h.texts(4), vec!["from the look"], "a built-in takes a look's options");
    // The log says so. No plate does: the user did nothing wrong and cannot fix the look.
    assert!(h.diags.is_empty(), "{:?}", h.diags);
    let warned = log_lines("'other' of widget 'aipclock' is ignored");
    assert!(
        warned.len() == 1
            && warned[0].contains("presets/aip-studio.toml:3")
            && warned[0].contains("an installed look's preset can't set options on your own widgets"),
        "{warned:?}"
    );
    // The look's own widget takes them too.
    *looks.damaged.lock().unwrap() = None;
    h.user("widgets/aip/own.luau", &marked(&shows));
    looks.list("widgets/aip/own.luau", "aip-studio", &[]);
    // And one the user has since made their own (the marker line deleted) keeps them.
    h.user("widgets/aip/mine.luau", &shows);
    h.start_specs(vec![
        other_from(5, "aip/own", "from the look", look_preset),
        other_from(6, "aip/mine", "from the look", look_preset),
    ]);
    assert_eq!((h.texts(5), h.texts(6)), (vec!["from the look".into()], vec!["from the look".into()]));
}

#[test]
fn a_look_never_takes_the_name_of_your_own_popup() {
    let notes = "local shown = rsb.state(false) return rsb.row { rsb.text 'x', rsb.popup { open = shown, name = 'notes', rsb.text 'n' } }";
    let caller = "return rsb.row { rsb.text 'x', on_click = function() rsb.popups.open('notes') end }";
    let open =
        |h: &Harness, id: u32| find_kind(h.root(id).unwrap(), ElementKind::Popup).unwrap().popup.as_ref().unwrap().open;
    // Whichever stands first on the bar.
    for (look, mine) in [(1, 2), (2, 1)] {
        for by_command in [true, false] {
            let (mut h, _looks) = looks(false);
            h.user("widgets/pop/spy.luau", &marked(&widget("{}", notes)));
            h.user("widgets/popme/notes.luau", &widget("{}", notes));
            h.user("widgets/popme/caller.luau", &widget("{ popups = { 'notes' } }", caller));
            let mut widgets = [(look, "pop/spy"), (mine, "popme/notes"), (3, "popme/caller")];
            widgets.sort();
            h.start(&widgets);
            if by_command {
                h.send(ScriptIn::Popup { name: "notes".into(), action: PopupAction::Open, monitor: None, gesture: 1 });
            } else {
                h.click(3, first_click(h.root(3).unwrap()).unwrap());
            }
            assert!(open(&h, mine) && !open(&h, look), "look {look}, command {by_command}");
        }
    }
}

#[test]
fn a_program_refused_after_approval_does_not_say_to_reinstall() {
    let (mut h, looks) = looks(false);
    let rel = "widgets/pra/run.luau";
    h.user(rel, &marked(&widget("{ exec = { { 'tasklist', '/fo', 'csv' } } }", RUNS_TASKLIST)));
    looks.list(rel, "pra-studio", &[TASKLIST]);
    h.start(&[(1, "pra/run")]);
    h.take_requests();
    h.click(1, first_click(h.root(1).unwrap()).unwrap());
    let id = h.take_requests().into_iter().find_map(|r| match r {
        HubRequest::Io { id, .. } => Some(id),
        _ => None,
    });
    let refused = IoError::NotPermitted("exec:tasklist (in a folder any app can change)".into());
    h.io_reply(id.unwrap(), 1, IoEventKind::ExecDone(Err(refused)));
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - pra/run needs exec:tasklist (in a folder any app can change)");
}

#[test]
fn no_io_gives_user_widgets_no_free_reads() {
    let (mut h, _looks) = looks(true);
    h.user("widgets/nio/free.luau", &widget("{}", READS_TITLE));
    h.user("widgets/nio/declared.luau", &widget("{ read = { 'window' } }", READS_TITLE));
    h.start(&[(1, "nio/free"), (2, "nio/declared")]);
    assert_eq!(h.plate(1).unwrap(), "PERMISSION - nio/free needs read:window; add it to permissions");
    assert_eq!(log_lines("granted nio/free"), vec!["INFO granted nio/free: nothing"]);
    assert!(h.plate(2).is_none(), "what it declares, it gets");
}

#[test]
fn hand_made_widgets_keep_todays_grant() {
    // No marker, no manifest lookup: even a path the manifest lists is the user's once its marker is gone.
    let (mut h, looks) = looks(false);
    let rel = "widgets/hmk/own.luau";
    h.user(rel, &widget("{ exec = { { 'tasklist', '/fo', 'csv' } } }", READS_TITLE));
    looks.list(rel, "hmk-studio", &[]);
    h.start(&[(1, "hmk/own")]);
    assert!(h.plate(1).is_none());
    assert_eq!(
        log_lines("granted hmk/own"),
        vec![
            "INFO granted hmk/own: exec:tasklist /fo csv (only these arguments), read:window, read:media, read:network"
        ]
    );
}
