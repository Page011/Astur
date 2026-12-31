//! Workspace subset of GlazeWM's WebSocket protocol, for unmodified YASB.
//! All sockets and JSON stay on this worker. The manager only publishes model
//! copies when changed and consumes focus commands through its existing queue.

use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::handshake::server::{ErrorResponse, Request, Response, ServerHandshake};
use tungstenite::handshake::MidHandshake;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{accept_hdr_with_config, Error, HandshakeError, Message, WebSocket};

use super::{Cmd, Manager};

const MAX_CLIENTS: usize = 16;
const IO_TICK: Duration = Duration::from_millis(16);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq)]
pub(super) enum Focus {
    Workspace {
        monitor: isize,
        index: usize,
    },
    Cycle {
        delta: i32,
        on_monitor: bool,
    },
    /// Set the layout of `target` (monitor handle, workspace index), or of the
    /// focused monitor's active workspace: a name, `next` or `previous`
    /// (config::layout_step). Moves no focus and shows no workspace.
    Layout {
        target: Option<(isize, usize)>,
        layout: String,
    },
}

#[derive(Default)]
struct Snapshot {
    monitors: Vec<MonitorState>,
    primary: usize,
    focused: usize,
    per_monitor: bool,
    labels: Vec<String>,
    workspace_process_names: bool,
    icons: Vec<String>,
    layout_cycle: Vec<String>,
    tiling: bool,
}

struct MonitorState {
    handle: isize,
    /// x, y, width, height of the whole monitor, physical pixels.
    rect: [i32; 4],
    active: usize,
    workspaces: Vec<WorkspaceState>,
}

struct WorkspaceState {
    windows: Vec<isize>,
    process_label: Option<String>,
    floating: Vec<isize>,
    focused: isize,
    layout: String,
}

/// Executable file name without a trailing `.exe` (any case), for workspace
/// labels: `C:\Apps\Code.exe` -> `Code`.
fn process_name(path: &str) -> Option<String> {
    let name = std::path::Path::new(path).file_name()?.to_str()?;
    let stem = if name.to_ascii_lowercase().ends_with(".exe") {
        &name[..name.len() - 4]
    } else {
        name
    };
    (!stem.is_empty()).then(|| stem.to_string())
}

fn rect_of(r: &super::RECT) -> [i32; 4] {
    [r.left, r.top, r.right - r.left, r.bottom - r.top]
}

impl Snapshot {
    fn matches(&self, mgr: &Manager) -> bool {
        self.primary == mgr.primary
            && self.focused == mgr.focused_mon
            && self.per_monitor == mgr.cfg.per_monitor
            && self.labels == mgr.cfg.workspace_names
            && self.workspace_process_names == mgr.cfg.yasb_workspace_process_names
            && self.icons == mgr.cfg.workspace_icons
            && self.layout_cycle == mgr.cfg.layout_cycle
            && self.tiling == mgr.tiling
            && self.monitors.len() == mgr.monitors.len()
            && self
                .monitors
                .iter()
                .zip(&mgr.monitors)
                .enumerate()
                .all(|(mi, (a, b))| {
                    a.handle == b.hmon
                        && a.rect == rect_of(&b.full)
                        && a.active == b.active
                        && a.workspaces.len() == b.workspaces.len()
                        && a.workspaces
                            .iter()
                            .zip(&b.workspaces)
                            .enumerate()
                            .all(|(wi, (a, b))| {
                                a.windows.iter().copied().eq(super::shown_windows(b))
                                    && a.floating == b.floating
                                    && a.focused == b.focused
                                    && a.layout == mgr.layout(mi, wi)
                            })
                })
    }

    fn from_manager(mgr: &Manager) -> Self {
        Self::from_manager_with(mgr, |h| unsafe { super::tracked_exe(super::hwnd_from(h)) })
    }

    fn from_manager_with<F>(mgr: &Manager, mut exe_for: F) -> Self
    where
        F: FnMut(isize) -> Option<String>,
    {
        Self {
            primary: mgr.primary,
            focused: mgr.focused_mon,
            per_monitor: mgr.cfg.per_monitor,
            labels: mgr.cfg.workspace_names.clone(),
            workspace_process_names: mgr.cfg.yasb_workspace_process_names,
            icons: mgr.cfg.workspace_icons.clone(),
            layout_cycle: mgr.cfg.layout_cycle.clone(),
            tiling: mgr.tiling,
            monitors: mgr
                .monitors
                .iter()
                .enumerate()
                .map(|(mi, m)| MonitorState {
                    handle: m.hmon,
                    rect: rect_of(&m.full),
                    active: m.active,
                    workspaces: m
                        .workspaces
                        .iter()
                        .enumerate()
                        .map(|(wi, w)| {
                            // The toggled-away scratchpad is not shown (#22).
                            let windows: Vec<_> = super::shown_windows(w).collect();
                            let mut processes: Vec<String> = Vec::new();
                            if mgr.cfg.yasb_workspace_process_names {
                                let mut seen: Vec<String> = Vec::new();
                                for &h in &windows {
                                    let Some(name) = exe_for(h).as_deref().and_then(process_name)
                                    else {
                                        continue;
                                    };
                                    let key = name.to_lowercase();
                                    if !seen.contains(&key) {
                                        seen.push(key);
                                        processes.push(name);
                                    }
                                }
                            }
                            WorkspaceState {
                                windows,
                                process_label: (!processes.is_empty())
                                    .then(|| processes.join(" + ")),
                                floating: w.floating.clone(),
                                focused: w.focused,
                                layout: mgr.layout(mi, wi).to_string(),
                            }
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn number(&self, mi: usize, wi: usize) -> usize {
        if self.per_monitor {
            wi + 1
        } else {
            let n = self.monitors.len();
            wi * n + (mi + n - self.primary % n) % n + 1
        }
    }

    fn name(&self, mi: usize, wi: usize) -> String {
        if self.per_monitor {
            // YASB keys buttons by name across ALL monitors. Local "1" alone
            // would merge unrelated workspaces. Display names remain friendly.
            format!("m{}-w{}", self.monitors[mi].handle, wi + 1)
        } else {
            self.number(mi, wi).to_string()
        }
    }

    fn workspace(&self, name: &str) -> Option<Focus> {
        self.monitors.iter().enumerate().find_map(|(mi, m)| {
            (0..m.workspaces.len()).find_map(|wi| {
                (self.name(mi, wi) == name).then_some(Focus::Workspace {
                    monitor: m.handle,
                    index: wi,
                })
            })
        })
    }

    /// Workspace `number`'s `workspace_icons` entry, "" when it has none.
    fn icon(&self, number: usize) -> &str {
        self.icons.get(number - 1).map_or("", String::as_str)
    }

    /// The layouts next / previous step through, in order.
    fn cycle(&self) -> Vec<&'static str> {
        super::config::cycle_list(&self.layout_cycle)
    }

    /// The pipe's `layouts` reply: one line, `ok {json}`.
    fn layouts_line(&self) -> String {
        if self.monitors.is_empty() {
            return "error layouts not ready\n".to_string();
        }
        let monitors: Vec<_> = self
            .monitors
            .iter()
            .enumerate()
            .map(|(mi, m)| {
                let workspaces: Vec<_> = m
                    .workspaces
                    .iter()
                    .enumerate()
                    .map(|(wi, w)| {
                        let number = self.number(mi, wi);
                        json!({
                            "workspace": number, "layout": w.layout, "icon": self.icon(number),
                            "windows": w.windows.len(), "empty": w.windows.is_empty(),
                        })
                    })
                    .collect();
                let active = m.workspaces.get(m.active);
                let [x, y, width, height] = m.rect;
                json!({
                    "monitor": mi + 1, "handle": m.handle,
                    "x": x, "y": y, "width": width, "height": height,
                    "focused": mi == self.focused,
                    "active_workspace": self.number(mi, m.active),
                    "layout": active.map_or("", |w| w.layout.as_str()),
                    "empty": active.is_none_or(|w| w.windows.is_empty()),
                    "workspaces": workspaces,
                })
            })
            .collect();
        format!(
            "ok {}\n",
            json!({"tiling": self.tiling, "layout_cycle": self.cycle(), "monitors": monitors})
        )
    }

    fn monitors_json(&self) -> Value {
        let monitors: Vec<_> = self
            .monitors
            .iter()
            .enumerate()
            .map(|(mi, m)| {
                let workspaces: Vec<_> = m
                    .workspaces
                    .iter()
                    .enumerate()
                    .map(|(wi, w)| {
                        let number = self.number(mi, wi);
                        let name = self.name(mi, wi);
                        let process_label = self.workspace_process_names.then(|| {
                            w.process_label
                                .as_ref()
                                .map(|names| format!("{number}: {names}"))
                        });
                        let label = self
                            .labels
                            .get(number - 1)
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .or_else(|| process_label.flatten())
                            .unwrap_or_else(|| number.to_string());
                        let windows: Vec<_> = w.windows.iter().map(|h| json!({
                    "type": "window", "id": format!("window-{h}"), "handle": h,
                    "title": "", "className": "", "processName": "",
                    "displayState": if wi == m.active { "shown" } else { "hidden" },
                    "state": {"type": if w.floating.contains(h) { "floating" } else { "tiling" }},
                })).collect();
                        json!({
                            "type": "workspace", "id": name, "name": name, "displayName": label,
                            "isDisplayed": wi == m.active,
                            "hasFocus": mi == self.focused && wi == m.active,
                            "children": windows,
                            // Astur's own fields; YASB's GlazeWM client ignores them.
                            "layout": w.layout, "icon": self.icon(number),
                            "windows": w.windows.len(), "empty": w.windows.is_empty(),
                        })
                    })
                    .collect();
                let [x, y, width, height] = m.rect;
                json!({"type": "monitor", "handle": m.handle,
                "hardwareId": format!("astur-{}", m.handle),
                "x": x, "y": y, "width": width, "height": height,
                "tiling": self.tiling, "children": workspaces})
            })
            .collect();
        // Astur's own field, like the ones on monitors and workspaces.
        json!({"monitors": monitors, "layout_cycle": self.cycle()})
    }
}

#[derive(Default)]
struct Published {
    port: u16, // zero = disabled
    revision: u64,
    snapshot: Arc<Snapshot>,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static STATE: LazyLock<(Mutex<Published>, Condvar)> =
    LazyLock::new(|| (Mutex::new(Published::default()), Condvar::new()));

pub(super) fn publish(mgr: &Manager) {
    // No lock, model copy or wakeup on the default (disabled) path.
    let wanted = mgr.cfg.workspace_server() || mgr.cfg.ipc_enabled;
    if !wanted && !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    ENABLED.store(wanted, Ordering::Relaxed);
    let mut state = STATE.0.lock().unwrap();
    let port = if mgr.cfg.workspace_server() {
        mgr.cfg.yasb_port
    } else {
        0
    };
    if state.port == port && state.snapshot.matches(mgr) {
        return;
    }
    state.port = port;
    state.snapshot = Arc::new(Snapshot::from_manager(mgr));
    state.revision = state.revision.wrapping_add(1);
    STATE.1.notify_one();
}

/// The pipe's `layouts` reply, from the manager's last published model. It
/// can trail a command sent in the same message by that command's run time.
pub(super) fn layouts_reply() -> String {
    let snapshot = Arc::clone(&STATE.0.lock().unwrap().snapshot);
    snapshot.layouts_line()
}

/// Runs only on the manager. Relative commands resolve here so rapid scroll
/// commands accumulate, instead of all targeting the same stale snapshot.
pub(super) unsafe fn focus_workspace(mgr: &mut Manager, focus: Focus) {
    if !mgr.cfg.workspace_server() || mgr.monitors.is_empty() {
        return;
    }
    let target = match focus {
        Focus::Layout { target, layout } => return change_layout(mgr, target, &layout),
        Focus::Workspace { monitor, index } => mgr
            .mon_by_hmon(monitor)
            .filter(|&mi| index < mgr.monitors[mi].workspaces.len())
            .map(|mi| (mi, index)),
        Focus::Cycle { delta, on_monitor } => {
            let mut mi = mgr.focused_mon;
            if on_monitor {
                let mut point = super::POINT::default();
                if super::GetCursorPos(&mut point).is_ok() {
                    let hmon = super::MonitorFromPoint(point, super::MONITOR_DEFAULTTONEAREST);
                    mi = mgr.mon_by_hmon(hmon.0 as isize).unwrap_or(mi);
                }
            }
            cycle_target(mgr, mi, delta, on_monitor)
        }
    };
    if let Some((mi, wi)) = target {
        super::show_workspace(mgr, mi, wi);
    }
}

unsafe fn change_layout(mgr: &mut Manager, target: Option<(isize, usize)>, layout: &str) {
    let at = match target {
        Some((monitor, index)) => mgr.mon_by_hmon(monitor).map(|mi| (mi, index)),
        None => mgr
            .monitors
            .get(mgr.focused_mon)
            .map(|m| (mgr.focused_mon, m.active)),
    };
    if let Some((mi, wi)) = at {
        super::set_layout_of(mgr, mi, wi, layout);
    }
}

fn cycle_target(mgr: &Manager, mi: usize, delta: i32, on_monitor: bool) -> Option<(usize, usize)> {
    let monitor = mgr.monitors.get(mi)?;
    let mut slots: Vec<_> = mgr
        .monitors
        .iter()
        .enumerate()
        .filter(|(i, _)| !on_monitor || *i == mi)
        .flat_map(|(i, m)| (0..m.workspaces.len()).map(move |w| (i, w)))
        .collect();
    if !mgr.cfg.per_monitor {
        slots.sort_by_key(|&(i, w)| mgr.ml_to_global(i, w));
    }
    let current = slots
        .iter()
        .position(|&slot| slot == (mi, monitor.active))?;
    let next = (current as i64 + i64::from(delta)).rem_euclid(slots.len() as i64) as usize;
    Some(slots[next])
}

fn response(command: &str, result: Result<Value, &str>) -> Message {
    let (data, error) = match result {
        Ok(data) => (data, None),
        Err(error) => (json!({}), Some(error)),
    };
    Message::Text(
        json!({
            "messageType": "client_response", "clientMessage": command,
            "success": error.is_none(), "error": error, "data": data,
        })
        .to_string()
        .into(),
    )
}

fn dispatch(
    command: &str,
    snapshot: &Snapshot,
    monitors: &Value,
    subscribed: &mut bool,
    enqueue: &mut impl FnMut(Focus),
) -> Message {
    let parts: Vec<_> = command.split_whitespace().collect();
    let result = match parts.as_slice() {
        ["query", "monitors"] => Ok(monitors.clone()),
        // Other names (YASB 3 adds window_managed, monitor_added and more) are
        // fine: those events just never come.
        ["sub", "-e", events @ ..]
            if events.contains(&"workspace_updated") || events.contains(&"all") =>
        {
            *subscribed = true;
            Ok(json!({"subscriptionId": "astur-workspaces"}))
        }
        ["unsub", "astur-workspaces"] => {
            *subscribed = false;
            Ok(json!({}))
        }
        ["command", "focus", "--workspace", name] => match snapshot.workspace(name) {
            Some(focus) => {
                enqueue(focus);
                Ok(json!({}))
            }
            None => Err("unknown workspace"),
        },
        ["command", "focus", flag] => {
            let cycle = match *flag {
                "--next-active-workspace-on-monitor" => Some((1, true)),
                "--prev-active-workspace-on-monitor" => Some((-1, true)),
                "--next-active-workspace" => Some((1, false)),
                "--prev-active-workspace" => Some((-1, false)),
                _ => None,
            };
            match cycle {
                Some((delta, on_monitor)) => {
                    enqueue(Focus::Cycle { delta, on_monitor });
                    Ok(json!({}))
                }
                None => Err("unsupported focus command"),
            }
        }
        // A layout name, `next` or `previous`: what the pipe's `layout` takes.
        ["command", "layout", layout, target @ ..]
            if super::config::layout_step(&[], "", layout).is_some() =>
        {
            let target = match target {
                [] => Ok(None),
                ["--workspace", name] => match snapshot.workspace(name) {
                    Some(Focus::Workspace { monitor, index }) => Ok(Some((monitor, index))),
                    _ => Err("unknown workspace"),
                },
                _ => Err("unsupported layout command"),
            };
            target.map(|target| {
                let layout = layout.to_string();
                enqueue(Focus::Layout { target, layout });
                json!({})
            })
        }
        // YASB sends these after every event even for a workspace-only widget.
        ["query", "binding-modes"] => Ok(json!({"bindingModes": []})),
        _ => Err("Astur supports workspace queries, subscriptions, focus and layout commands only"),
    };
    response(command, result)
}

type HeaderCheck = fn(&Request, Response) -> Result<Response, ErrorResponse>;
type Pending = MidHandshake<ServerHandshake<TcpStream, HeaderCheck>>;

// Qt's native QWebSocket sends no Origin by default. Browsers always do: reject
// them, including localhost pages, so visiting a site cannot control the WM.
#[allow(clippy::result_large_err)]
fn check_origin(request: &Request, response: Response) -> Result<Response, ErrorResponse> {
    if request.headers().contains_key("origin") {
        let mut denied = ErrorResponse::new(Some("Browser origins are not allowed".into()));
        *denied.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
        Err(denied)
    } else {
        Ok(response)
    }
}

enum Connection {
    Handshake(Pending),
    Open {
        socket: WebSocket<TcpStream>,
        subscribed: bool,
        revision: u64,
    },
}

struct Peer {
    connection: Option<Connection>,
    connected: Instant,
}

fn handshake_result(
    result: Result<WebSocket<TcpStream>, HandshakeError<ServerHandshake<TcpStream, HeaderCheck>>>,
) -> Option<Connection> {
    match result {
        Ok(socket) => Some(Connection::Open {
            socket,
            subscribed: false,
            revision: 0,
        }),
        Err(HandshakeError::Interrupted(pending)) => Some(Connection::Handshake(pending)),
        Err(HandshakeError::Failure(_)) => None,
    }
}

fn pending_io(result: Result<(), Error>) -> bool {
    match result {
        Ok(()) => true,
        Err(Error::Io(e)) => e.kind() == io::ErrorKind::WouldBlock,
        Err(_) => false,
    }
}

impl Peer {
    fn tick(
        &mut self,
        revision: u64,
        snapshot: &Snapshot,
        monitors: &Value,
        enqueue: &mut impl FnMut(Focus),
    ) -> bool {
        let Some(connection) = self.connection.take() else {
            return false;
        };
        self.connection = match connection {
            Connection::Handshake(pending) => {
                if self.connected.elapsed() >= HANDSHAKE_TIMEOUT {
                    return false;
                }
                handshake_result(pending.handshake())
            }
            Connection::Open {
                mut socket,
                mut subscribed,
                revision: old_revision,
            } => {
                let was_subscribed = subscribed;
                if !pending_io(socket.flush()) {
                    return false;
                }
                // Bounded work per peer: a chatty client cannot starve others.
                for _ in 0..16 {
                    match socket.read() {
                        Ok(Message::Text(text)) => {
                            let reply =
                                dispatch(&text, snapshot, monitors, &mut subscribed, enqueue);
                            if !pending_io(socket.send(reply)) {
                                return false;
                            }
                        }
                        Ok(Message::Close(_)) => {
                            let _ = socket.flush();
                            return false;
                        }
                        Ok(Message::Ping(_) | Message::Pong(_)) => {}
                        Ok(_) => return false,
                        Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => return false,
                    }
                }
                if was_subscribed && subscribed && revision != old_revision {
                    let event = Message::Text(json!({
                        "messageType": "event_subscription", "subscriptionId": "astur-workspaces",
                        "success": true, "error": null, "data": {"eventType": "workspace_updated"},
                    }).to_string().into());
                    if !pending_io(socket.send(event)) {
                        return false;
                    }
                }
                self.connection = Some(Connection::Open {
                    socket,
                    subscribed,
                    revision,
                });
                return true;
            }
        };
        self.connection.is_some()
    }
}

struct Server {
    listener: TcpListener,
    peers: Vec<Peer>,
}

impl Server {
    fn bind(port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            peers: Vec::new(),
        })
    }

    fn tick(
        &mut self,
        revision: u64,
        snapshot: &Snapshot,
        monitors: &Value,
        mut enqueue: impl FnMut(Focus),
    ) {
        for _ in 0..MAX_CLIENTS {
            let Ok((stream, _)) = self.listener.accept() else {
                break;
            };
            if self.peers.len() >= MAX_CLIENTS || stream.set_nonblocking(true).is_err() {
                continue;
            }
            let _ = stream.set_nodelay(true);
            let config = WebSocketConfig::default()
                .read_buffer_size(4096)
                .write_buffer_size(0)
                .max_write_buffer_size(1024 * 1024)
                .max_message_size(Some(4096))
                .max_frame_size(Some(4096));
            let connection = handshake_result(accept_hdr_with_config(
                stream,
                check_origin as HeaderCheck,
                Some(config),
            ));
            if connection.is_some() {
                self.peers.push(Peer {
                    connection,
                    connected: Instant::now(),
                });
            }
        }
        self.peers
            .retain_mut(|p| p.tick(revision, snapshot, monitors, &mut enqueue));
    }
}

pub(super) fn worker() {
    let mut server: Option<Server> = None;
    let mut bound_port = 0;
    let mut cached_revision = 0;
    let mut monitors = json!({"monitors": []});
    let mut failed_port = None;
    loop {
        let (port, revision, snapshot) = {
            let mut state = STATE.0.lock().unwrap();
            if state.port == 0 {
                server = None; // Close listeners and clients on hot disable.
                bound_port = 0;
                state = STATE.1.wait_while(state, |s| s.port == 0).unwrap();
            }
            (state.port, state.revision, Arc::clone(&state.snapshot))
        };
        if bound_port != port {
            server = None;
            bound_port = 0;
            match Server::bind(port) {
                Ok(new) => {
                    server = Some(new);
                    bound_port = port;
                    failed_port = None;
                }
                Err(error) => {
                    if failed_port != Some(port) {
                        if super::log_on(super::LOG_ERROR) {
                            super::log_push(
                                super::LOG_ERROR,
                                &format!("YASB cannot bind 127.0.0.1:{port}: {error}"),
                            );
                        }
                        failed_port = Some(port);
                    }
                    let state = STATE.0.lock().unwrap();
                    let _ = STATE
                        .1
                        .wait_timeout_while(state, Duration::from_secs(2), |s| s.port == port);
                    continue;
                }
            }
        }
        if revision != cached_revision {
            monitors = snapshot.monitors_json();
            cached_revision = revision;
        }
        if let Some(server) = server.as_mut() {
            server.tick(revision, &snapshot, &monitors, |focus| {
                super::push_cmd(Cmd::YasbFocus(focus))
            });
        }
        let state = STATE.0.lock().unwrap();
        // Model changes wake immediately. The short timeout services sockets;
        // no manager polling, processes spawned, or socket work on input paths.
        let wait = if server.as_ref().is_some_and(|s| s.peers.is_empty()) {
            Duration::from_millis(100)
        } else {
            IO_TICK
        };
        let _ = STATE
            .1
            .wait_timeout_while(state, wait, |s| s.revision == revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use tungstenite::client::IntoClientRequest;

    fn manager(per_monitor: bool) -> Manager {
        let mut mgr = Manager {
            monitors: (0..2)
                .map(|i| super::super::Monitor::new(0x1000 + i, super::super::RECT::default(), 3))
                .collect(),
            primary: 1,
            focused_mon: 1,
            tiling: true,
            cfg: super::super::Config::defaults(),
            pending_launch_mon: 0,
            natural: Default::default(),
            hidden_width: Default::default(),
        };
        mgr.cfg.per_monitor = per_monitor;
        mgr.cfg.workspace_names = vec!["Code \"main\"".into(), "Chat".into()];
        mgr.monitors[1].active = 1;
        mgr.monitors[1].workspaces[1].windows = vec![123, 456];
        mgr.monitors[1].workspaces[1].floating = vec![456];
        mgr
    }

    #[test]
    fn model_matches_yasb_names_handles_occupancy_and_focus() {
        let mut mgr = manager(true);
        let state = Snapshot::from_manager(&mgr);
        let data = state.monitors_json();
        let monitors = data["monitors"].as_array().unwrap();
        let first = &monitors[0]["children"][0];
        let second = &monitors[1]["children"][0];
        assert_ne!(
            first["name"], second["name"],
            "YASB uses globally unique keys"
        );
        assert_eq!(first["displayName"], "Code \"main\"");
        assert_eq!(first["displayName"], second["displayName"]);
        assert_eq!(monitors[1]["handle"], 0x1001);
        let focused = &monitors[1]["children"][1];
        assert_eq!(focused["hasFocus"], true);
        assert_eq!(focused["isDisplayed"], true);
        assert_eq!(focused["children"].as_array().unwrap().len(), 2);
        assert_eq!(focused["children"][0]["handle"], 123);
        assert_eq!(focused["children"][1]["state"]["type"], "floating");
        assert_eq!(
            state.workspace(focused["name"].as_str().unwrap()),
            Some(Focus::Workspace {
                monitor: 0x1001,
                index: 1
            })
        );
        assert!(state.matches(&mgr));
        mgr.monitors[1].workspaces[1].windows.pop();
        assert!(!state.matches(&mgr));
        let shared = Snapshot::from_manager(&manager(false));
        assert_eq!(shared.name(1, 0), "1", "primary owns workspace 1");
        assert_eq!(shared.name(0, 0), "2");
        assert_eq!(shared.name(1, 1), "3");
        assert_eq!(cycle_target(&manager(false), 1, 1, false), Some((0, 1)));
        assert_eq!(cycle_target(&manager(false), 1, -1, false), Some((0, 0)));
        assert_eq!(cycle_target(&manager(true), 0, -1, true), Some((0, 2)));
        assert_eq!(cycle_target(&manager(true), 1, 1, true), Some((1, 2)));
    }

    #[test]
    fn process_names_drop_only_the_exe_suffix() {
        assert_eq!(
            process_name(r"C:\Program Files\Code.exe").as_deref(),
            Some("Code")
        );
        assert_eq!(
            process_name(r"C:\Apps\chrome.EXE").as_deref(),
            Some("chrome")
        );
        assert_eq!(
            process_name(r"C:\Apps\my.tool.Exe").as_deref(),
            Some("my.tool")
        );
        assert_eq!(process_name(r"C:\Apps\tool").as_deref(), Some("tool"));
        assert_eq!(process_name(".exe"), None);
    }

    #[test]
    fn unlabelled_workspaces_show_unique_process_names() {
        let mut mgr = manager(true);
        mgr.cfg.workspace_names.clear();
        mgr.monitors[1].workspaces[1].windows = vec![123, 456, 789, 321, 654];
        let disabled =
            Snapshot::from_manager_with(&mgr, |_| panic!("process lookup must be off by default"));
        assert_eq!(
            disabled.monitors_json()["monitors"][1]["children"][1]["displayName"],
            "2"
        );
        assert!(disabled.matches(&mgr));
        mgr.cfg.yasb_workspace_process_names = true;
        assert!(!disabled.matches(&mgr));
        let state = Snapshot::from_manager_with(&mgr, |h| match h {
            123 => Some(r"C:\Apps\Code.exe".into()),
            456 => Some(r"C:\Apps\chrome.EXE".into()),
            789 => Some(r"C:\Other\code.Exe".into()),
            321 => Some(r"C:\Apps\Äpp.exe".into()),
            654 => Some(r"C:\Apps\äpp.exe".into()),
            _ => None,
        });
        let data = state.monitors_json();
        let busy = &data["monitors"][1]["children"][1];
        assert_eq!(busy["displayName"], "2: Code + chrome + Äpp");
        let empty = &data["monitors"][0]["children"][0];
        assert_eq!(empty["displayName"], "1");

        mgr.cfg.workspace_names = vec![String::new(), "Manual".into()];
        let state = Snapshot::from_manager_with(&mgr, |_| None);
        let data = state.monitors_json();
        assert_eq!(data["monitors"][1]["children"][1]["displayName"], "Manual");
    }

    #[test]
    fn commands_are_strict_and_only_enqueue_workspace_actions() {
        let state = Snapshot::from_manager(&manager(false));
        let monitors = state.monitors_json();
        let mut subscribed = false;
        let mut commands = Vec::new();
        for bad in [
            "command focus --workspace 0",
            "command focus --workspace 999",
            "command focus --workspace 1 extra",
            "command shell calc.exe",
            "launch calc.exe",
            "command toggle-tiling-direction",
            "sub -e unsupported",
            "query monitors extra",
        ] {
            let reply = dispatch(bad, &state, &monitors, &mut subscribed, &mut |f| {
                commands.push(f)
            });
            let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
            assert_eq!(reply["success"], false, "{bad}");
        }
        assert!(commands.is_empty());
        assert!(!subscribed);
        for command in [
            "command focus --workspace 1",
            "command focus --next-active-workspace-on-monitor",
            "command focus --prev-active-workspace",
        ] {
            let reply = dispatch(command, &state, &monitors, &mut subscribed, &mut |f| {
                commands.push(f)
            });
            let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
            assert_eq!(reply["success"], true);
        }
        assert_eq!(
            commands,
            vec![
                Focus::Workspace {
                    monitor: 0x1001,
                    index: 0
                },
                Focus::Cycle {
                    delta: 1,
                    on_monitor: true
                },
                Focus::Cycle {
                    delta: -1,
                    on_monitor: false
                }
            ]
        );
        // YASB 3's GlazewmWorkspaceList line, word for word.
        let yasb3 = "sub -e workspace_activated workspace_deactivated workspace_updated focus_changed focused_container_moved window_managed window_unmanaged monitor_added monitor_removed monitor_updated user_config_changed";
        let reply = dispatch(yasb3, &state, &monitors, &mut subscribed, &mut |f| {
            commands.push(f)
        });
        let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(reply["success"], true);
        assert!(subscribed);
    }

    #[test]
    fn layout_commands_take_a_direction_and_an_optional_workspace() {
        let state = Snapshot::from_manager(&manager(false));
        let monitors = state.monitors_json();
        let mut commands = Vec::new();
        let mut send = |command: &str| {
            let reply = dispatch(command, &state, &monitors, &mut false, &mut |f| {
                commands.push(f)
            });
            serde_json::from_str::<Value>(reply.to_text().unwrap()).unwrap()["success"] == true
        };
        for bad in [
            "command layout",
            "command layout nope",
            "command layout next --workspace",
            "command layout next --workspace 999",
            "command layout next --workspace 1 extra",
            "command layout next 1",
        ] {
            assert!(!send(bad), "{bad}");
        }
        assert!(send("command layout next"));
        assert!(send("command layout previous --workspace 1"));
        assert!(send("command layout mosaic --workspace 1"));
        assert_eq!(
            commands,
            vec![
                Focus::Layout {
                    target: None,
                    layout: "next".into()
                },
                Focus::Layout {
                    target: Some((0x1001, 0)),
                    layout: "previous".into()
                },
                Focus::Layout {
                    target: Some((0x1001, 0)),
                    layout: "mosaic".into()
                }
            ]
        );
    }

    #[test]
    fn a_layout_command_changes_its_workspace_and_leaves_the_focus() {
        let mut mgr = manager(false);
        mgr.cfg.yasb_enabled = true;
        mgr.cfg.layout_cycle = vec!["mosaic".into(), "grid".into()];
        let before = Snapshot::from_manager(&mgr);
        let (focused, active) = (mgr.focused_mon, mgr.monitors[0].active);
        let hidden = (active + 1) % mgr.monitors[0].workspaces.len();
        let monitor = mgr.monitors[0].hmon;
        let target = Some((monitor, hidden));
        let send = |mgr: &mut Manager, layout: &str| {
            let layout = layout.to_string();
            unsafe { focus_workspace(mgr, Focus::Layout { target, layout }) };
        };
        send(&mut mgr, "next");
        assert_eq!(mgr.layout(0, hidden), "mosaic");
        send(&mut mgr, "previous");
        assert_eq!(mgr.layout(0, hidden), "grid");
        send(&mut mgr, "columns");
        assert_eq!(mgr.layout(0, hidden), "columns", "named: even if skipped");
        assert_eq!((mgr.focused_mon, mgr.monitors[0].active), (focused, active));
        assert_eq!(mgr.layout(0, active), "dwindle", "only the target");
        assert!(!before.matches(&mgr), "published: workspace_updated");
    }

    #[test]
    fn the_layout_cycle_is_served_as_it_steps_and_published() {
        let mut mgr = manager(false);
        let before = Snapshot::from_manager(&mgr);
        let all = json!(super::super::config::LAYOUTS);
        assert_eq!(before.monitors_json()["layout_cycle"], all, "empty: all");
        mgr.cfg.layout_cycle = vec!["mosaic".into(), "-grid".into(), "rows".into()];
        assert!(!before.matches(&mgr));
        let state = Snapshot::from_manager(&mgr);
        assert_eq!(
            state.monitors_json()["layout_cycle"],
            json!(["mosaic", "rows"])
        );
        let line = state.layouts_line();
        let data: Value = serde_json::from_str(line.strip_prefix("ok ").unwrap()).unwrap();
        assert_eq!(data["layout_cycle"], json!(["mosaic", "rows"]));
    }

    #[test]
    fn query_monitors_carries_layout_icon_emptiness_and_geometry() {
        let mut mgr = manager(false);
        mgr.cfg.layout = "columns".into();
        mgr.cfg.workspace_icons = vec!["A".into(), "B".into()];
        mgr.monitors[0].full = super::super::RECT {
            left: -1920,
            top: 40,
            right: 0,
            bottom: 1120,
        };
        mgr.monitors[1].workspaces[1].layout = Some("mosaic");
        let data = Snapshot::from_manager(&mgr).monitors_json();
        let left = &data["monitors"][0];
        assert_eq!(
            (&left["x"], &left["y"], &left["width"], &left["height"]),
            (&json!(-1920), &json!(40), &json!(1920), &json!(1080))
        );
        assert_eq!(left["tiling"], true);
        // Primary is monitor 1, so it owns workspace 1 and monitor 0 gets 2.
        assert_eq!(left["children"][0]["icon"], "B");
        assert_eq!(left["children"][0]["displayName"], "Chat");
        assert_eq!(left["children"][1]["icon"], "", "list shorter: no icon");
        assert_eq!(left["children"][0]["layout"], "columns");
        assert_eq!(left["children"][0]["empty"], true);
        assert_eq!(left["children"][0]["windows"], 0);
        let busy = &data["monitors"][1]["children"][1];
        assert_eq!(busy["layout"], "mosaic", "a runtime switch");
        assert_eq!(busy["empty"], false);
        assert_eq!(busy["windows"], 2);
    }

    #[test]
    fn layout_icon_tiling_and_geometry_changes_publish() {
        type Change = fn(&mut Manager);
        let changes: [Change; 5] = [
            |m| m.monitors[0].workspaces[2].layout = Some("grid"),
            |m| m.cfg.layout = "rows".into(),
            |m| m.cfg.workspace_icons = vec!["Z".into()],
            |m| m.tiling = false,
            |m| m.monitors[0].full.right = 800,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut mgr = manager(false);
            let state = Snapshot::from_manager(&mgr);
            assert!(state.matches(&mgr));
            change(&mut mgr);
            assert!(!state.matches(&mgr), "change {i}");
        }
    }

    #[test]
    fn pipe_layouts_reply_lists_every_monitor_and_workspace() {
        let mut mgr = manager(false);
        mgr.cfg.workspace_icons = vec!["A".into()];
        mgr.monitors[1].workspaces[1].layout = Some("mosaic");
        let line = Snapshot::from_manager(&mgr).layouts_line();
        assert_eq!(line.lines().count(), 1);
        assert!(line.ends_with(char::from(10)));
        let data: Value = serde_json::from_str(line.strip_prefix("ok ").unwrap()).unwrap();
        assert_eq!(data["tiling"], true);
        let main = &data["monitors"][1];
        assert_eq!(main["monitor"], 2);
        assert_eq!(main["handle"], 0x1001);
        assert_eq!(main["focused"], true);
        assert_eq!(main["active_workspace"], 3);
        assert_eq!(main["layout"], "mosaic");
        assert_eq!(main["empty"], false);
        assert_eq!(
            main["workspaces"][0],
            json!({"workspace": 1, "layout": "dwindle", "icon": "A", "windows": 0, "empty": true})
        );
        assert_eq!(data["monitors"][0]["focused"], false);
        assert_eq!(
            Snapshot::default().layouts_line(),
            "error layouts not ready\n"
        );
    }

    struct TestServer {
        address: std::net::SocketAddr,
        stop: Arc<AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
        update: mpsc::Sender<Snapshot>,
        commands: mpsc::Receiver<Focus>,
    }

    impl TestServer {
        fn start() -> Self {
            let mut server = Server::bind(0).unwrap();
            let address = server.listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let running = Arc::clone(&stop);
            let (update, updates) = mpsc::channel();
            let (commands_tx, commands) = mpsc::channel();
            let join = std::thread::spawn(move || {
                let mut snapshot = Snapshot::from_manager(&manager(false));
                let mut monitors = snapshot.monitors_json();
                let mut revision = 1;
                while !running.load(Ordering::Relaxed) {
                    if let Ok(next) = updates.try_recv() {
                        snapshot = next;
                        monitors = snapshot.monitors_json();
                        revision += 1;
                    }
                    server.tick(revision, &snapshot, &monitors, |f| {
                        let _ = commands_tx.send(f);
                    });
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            Self {
                address,
                stop,
                join: Some(join),
                update,
                commands,
            }
        }

        fn connect(&self) -> WebSocket<TcpStream> {
            let stream = TcpStream::connect(self.address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            tungstenite::client(format!("ws://{}", self.address), stream)
                .unwrap()
                .0
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            self.join.take().unwrap().join().unwrap();
        }
    }

    fn read_json(socket: &mut WebSocket<TcpStream>) -> Value {
        serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
    }

    #[test]
    fn real_websocket_yasb_queries_subscribes_switches_and_reconnects() {
        let server = TestServer::start();
        // An incomplete handshake must not hold up a real YASB connection.
        let _slow_handshake = TcpStream::connect(server.address).unwrap();
        let mut socket = server.connect();
        socket.send(Message::text("sub -e workspace_activated workspace_deactivated workspace_updated focus_changed focused_container_moved")).unwrap();
        socket.send(Message::text("query monitors")).unwrap();
        let ack = read_json(&mut socket);
        assert_eq!(ack["success"], true);
        assert_eq!(ack["data"]["subscriptionId"], "astur-workspaces");
        let query = read_json(&mut socket);
        assert_eq!(query["clientMessage"], "query monitors");
        assert_eq!(query["data"]["monitors"].as_array().unwrap().len(), 2);

        socket
            .send(Message::text("command focus --workspace 2"))
            .unwrap();
        assert_eq!(read_json(&mut socket)["success"], true);
        assert_eq!(
            server
                .commands
                .recv_timeout(Duration::from_secs(3))
                .unwrap(),
            Focus::Workspace {
                monitor: 0x1000,
                index: 0
            }
        );
        let mut changed = manager(false);
        changed.focused_mon = 0;
        server
            .update
            .send(Snapshot::from_manager(&changed))
            .unwrap();
        assert_eq!(read_json(&mut socket)["messageType"], "event_subscription");
        socket.send(Message::text("query monitors")).unwrap();
        assert_eq!(
            read_json(&mut socket)["data"]["monitors"][0]["children"][0]["hasFocus"],
            true
        );
        // No duplicate events when state is unchanged: next reply is the ping.
        socket.send(Message::Ping(vec![1, 2, 3].into())).unwrap();
        assert_eq!(socket.read().unwrap(), Message::Pong(vec![1, 2, 3].into()));
        socket.close(None).unwrap();
        let mut reconnected = server.connect();
        reconnected.send(Message::text("query monitors")).unwrap();
        assert_eq!(read_json(&mut reconnected)["success"], true);
    }

    #[test]
    fn browser_origin_rejected_and_port_conflicts_do_not_panic() {
        let server = TestServer::start();
        assert!(Server::bind(server.address.port()).is_err());
        let stream = TcpStream::connect(server.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = format!("ws://{}", server.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", "http://localhost".parse().unwrap());
        match tungstenite::client(request, stream) {
            Err(HandshakeError::Failure(Error::Http(response))) => {
                assert_eq!(response.status(), 403)
            }
            _ => panic!("browser origin was not rejected"),
        }
        let mut socket = server.connect();
        socket.send(Message::text("query monitors")).unwrap();
        assert_eq!(read_json(&mut socket)["success"], true);
    }
}
