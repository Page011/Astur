//! The commands that are not the bar itself: sending to a running bar,
//! `eject`, `types`, and the look commands (`install`, `uninstall`). Each
//! returns the process exit code (0 done, 1 failed, 2 bad usage,
//! 3 no bar running, 4 the bar could not be reached).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use rsb_core::contract::Reply as JsonReply;
use rsb_core::ipc::{Command, Reply};

use crate::firstrun;
use crate::pipe::{self, SendError};

/// A command to the running bar; the reply goes to stdout, a refusal to stderr.
pub fn send(command: &Command) -> ExitCode {
    send_with(command, |c| pipe::send(c, Duration::from_secs(2)))
}

/// `rsb status`: the table for people, or with `json` the one line the bar sent.
pub fn status(json: bool) -> ExitCode {
    send_shaped(
        &Command::Status,
        |c| pipe::send(c, Duration::from_secs(2)),
        |text| if json { text.to_string() } else { crate::status::table(text) },
    )
}

/// The same with the transport replaced, so the exit codes are testable.
pub fn send_with(command: &Command, transport: impl FnOnce(&Command) -> Result<Reply, SendError>) -> ExitCode {
    send_shaped(command, transport, str::to_string)
}

fn send_shaped(
    command: &Command,
    transport: impl FnOnce(&Command) -> Result<Reply, SendError>,
    shape: impl FnOnce(&str) -> String,
) -> ExitCode {
    match transport(command) {
        Ok(Reply::Ok(text)) => {
            println!("{}", shape(&text));
            ExitCode::SUCCESS
        }
        Ok(Reply::Err(text)) => {
            eprintln!("rsb: {text}");
            ExitCode::from(1)
        }
        Err(SendError::NoBar) => {
            eprintln!("rsb: no bar is running (start it with: rsb)");
            ExitCode::from(3)
        }
        Err(SendError::Refused(why)) => {
            eprintln!("rsb: the bar could not be reached: {why}");
            ExitCode::from(4)
        }
    }
}

/// `rsb settings <verb>`: answered in this process, one line of JSON on
/// stdout, exit 0, 1 or 2.
pub fn settings(
    config_dir: Option<&Path>,
    log_dir: Option<&Path>,
    cmd: &crate::settings::grammar::SettingsCmd,
) -> ExitCode {
    crate::settings::run::run(config_dir, log_dir, cmd)
}

/// `rsb install --check`, `rsb install`, `rsb uninstall` and the hidden
/// `rsb look-sandbox`: answered in this process by `serve` (given the config
/// and log folders), one line of JSON on stdout, exit 0, 1 or 2. None of
/// them runs as administrator.
pub fn look(
    config_dir: Option<&Path>,
    log_dir: Option<&Path>,
    serve: impl FnOnce(&Path, &Path) -> JsonReply,
) -> ExitCode {
    crate::settings::run::print(&look_reply(config_dir, log_dir, serve))
}

fn look_reply(
    config_dir: Option<&Path>,
    log_dir: Option<&Path>,
    serve: impl FnOnce(&Path, &Path) -> JsonReply,
) -> JsonReply {
    use crate::settings::run::{device_refusal, is_device_path};
    use rsb_core::contract::{ErrorCode, SettingsError};
    if crate::cfgwrite::win::is_elevated() {
        return JsonReply::Err(
            SettingsError::new(
                ErrorCode::Elevated,
                "RSB is running as administrator; looks are not installed from an administrator process",
            )
            .with_next("start it without administrator rights"),
        );
    }
    let (config, log) = (crate::paths::config_dir(config_dir), crate::paths::log_dir(log_dir));
    for (path, what) in [(&config, "config"), (&log, "log")] {
        if is_device_path(path) {
            return JsonReply::Err(device_refusal(what));
        }
    }
    // A panic still answers with one line of JSON, so the caller can read it.
    catch_unwind(AssertUnwindSafe(|| serve(&config, &log))).unwrap_or_else(|_| {
        JsonReply::Err(
            SettingsError::new(ErrorCode::Internal, "something failed inside").with_next("report it with rsb.log"),
        )
    })
}

/// `rsb inspect`: asked of the running bar.
pub fn inspect(opts: &crate::inspect::InspectOpts) -> ExitCode {
    crate::inspect::run(opts)
}

pub fn eject(config_dir: &Path, widget: &str) -> ExitCode {
    match firstrun::eject(config_dir, widget) {
        Ok(done) => {
            for f in &done.copied {
                println!("copied {}", f.replace('/', "\\"));
            }
            for f in &done.kept {
                println!("kept your {}", f.replace('/', "\\"));
            }
            println!("save it and the bar picks the change up; delete the file to go back to the built-in");
            if let Some(look) = crate::install::options_lost(config_dir, widget) {
                println!("{look}'s options for {widget} do not apply to your copy; set them in bar.toml");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rsb: {e}");
            ExitCode::from(1)
        }
    }
}

pub fn eject_preset(config_dir: &Path, preset: &str) -> ExitCode {
    match firstrun::eject_preset(config_dir, preset) {
        Ok(done) => {
            for f in &done.copied {
                println!("copied {}", f.replace('/', "\\"));
            }
            for f in &done.kept {
                println!("kept your {}", f.replace('/', "\\"));
            }
            println!(
                "set preset = \"{}\" in bar.toml to use it; save a change and the bar picks it up",
                firstrun::CUSTOM_PRESET
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rsb: {e}");
            ExitCode::from(1)
        }
    }
}

pub fn types(config_dir: &Path) -> ExitCode {
    if let Err(e) = std::fs::create_dir_all(config_dir) {
        eprintln!("rsb: cannot create the config folder: {e}");
        return ExitCode::from(1);
    }
    match firstrun::write_types(config_dir) {
        Ok(wrote) if wrote.is_empty() => {
            println!("types are up to date");
            ExitCode::SUCCESS
        }
        Ok(wrote) => {
            for f in wrote {
                println!("wrote {}", f.replace('/', "\\"));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rsb: cannot write the type files: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ExitCode has no Eq: compare through its debug text.
    fn code(c: ExitCode) -> String {
        format!("{c:?}")
    }

    #[test]
    fn replies_and_refusals_map_to_the_documented_exit_codes() {
        let cmd = Command::Reload;
        assert_eq!(code(send_with(&cmd, |_| Ok(Reply::Ok("done".into())))), code(ExitCode::SUCCESS));
        assert_eq!(code(send_with(&cmd, |_| Ok(Reply::Err("no".into())))), code(ExitCode::from(1)));
        assert_eq!(code(send_with(&cmd, |_| Err(SendError::NoBar))), code(ExitCode::from(3)));
        assert_eq!(code(send_with(&cmd, |_| Err(SendError::Refused("another user".into())))), code(ExitCode::from(4)));
    }

    #[test]
    fn look_commands_refuse_elevated_and_device_folders_and_answer_a_panic() {
        use crate::cfgwrite::win::FAKE_HIGH;
        use rsb_core::contract::ErrorCode;
        let code_of = |r: JsonReply| match r {
            JsonReply::Err(e) => e.code,
            JsonReply::Ok(v) => panic!("served: {v}"),
        };
        let dir = std::env::temp_dir();
        let ok = |_: &Path, _: &Path| JsonReply::Ok(serde_json::json!({"kind": "x"}));
        FAKE_HIGH.with(|c| c.set(Some(false)));
        assert!(matches!(look_reply(Some(&dir), Some(&dir), ok), JsonReply::Ok(_)));
        assert_eq!(code_of(look_reply(Some(Path::new("NUL")), Some(&dir), ok)), ErrorCode::BadUsage);
        assert_eq!(code_of(look_reply(Some(&dir), Some(Path::new("COM1")), ok)), ErrorCode::BadUsage);
        assert_eq!(code_of(look_reply(Some(&dir), Some(&dir), |_, _| panic!("a bug"))), ErrorCode::Internal);
        FAKE_HIGH.with(|c| c.set(Some(true)));
        assert_eq!(code_of(look_reply(Some(&dir), Some(&dir), ok)), ErrorCode::Elevated);
        FAKE_HIGH.with(|c| c.set(None));
    }
}
