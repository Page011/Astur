# YASB workspaces

Astur can serve the workspace part of GlazeWM's localhost WebSocket protocol.
Use YASB's existing `glazewm.workspaces.GlazewmWorkspacesWidget`; no YASB fork,
GlazeWM process, helper script, or custom plugin is required.

## Setup

In **Astur Settings > Integrations**, turn on **YASB workspaces** and choose the
port (changes apply as you make them): Astur serves its workspaces while you set
YASB up. The same page can copy the server address, widget YAML with your port,
and example CSS. Follow its YASB setup steps, then on the **Status bar** page set
**Status bar** to **YASB**, which keeps the server on by itself and hides the bar
you had. To go back, pick **Legacy** (Astur's own bar) or **RSB** there; turn off
**YASB workspaces** too if nothing else uses it.

For manual configuration (the portable Astur has no Settings app):

1. Use Astur 3.0 or later. In `astur.conf` (Settings > Troubleshooting > Files
   lists the file Astur reads and opens it; normally in `%APPDATA%\Astur`, or
   `%USERPROFILE%\.astur` with `config_folder = home`), set these (change the
   lines already there, or add them):

   ```ini
   status_bar = yasb
   yasb_port = 6123
   ```

   It hot-reloads. `ipc_enabled` is separate and can stay false. (Before 3.0 this
   was `yasb_enabled = true`, plus `enabled = false` in `navbar.conf`.)

2. Merge the widget definition in [workspaces.yaml](workspaces.yaml) into your
   YASB configuration. Add `astur_workspaces` to your bar's `widgets.left` list.
   In that bar's `window_flags`, set `windows_app_bar: true`. This reserves space;
   Astur responds to Windows work-area changes and tiles below/above the bar.
   Existing GlazeWM workspace CSS works; the example CSS supplies a basic style.

3. Restart/reload YASB. Use `ws://127.0.0.1:6123` explicitly. If another app owns
   port 6123, choose a free port in **both** Astur and the widget configuration.
   Stop GlazeWM if it is running: two window managers must not manage the desktop.

## Supported behavior

- Live active, focused, occupied, and empty workspace indicators.
- Configured workspace labels and optional app icons, including floating-window
  filtering. YASB reads icons from the real window handles. Set
  `yasb_workspace_process_names = true` to label workspaces without a non-empty
  `workspace_names` entry as their number and window process names, e.g.
  `2: Code + Chrome`. Off by default, and ignored for entries `workspace_names`
  already names. Only YASB and RSB read this; Astur's own bar uses
  `workspace_label` and `workspace_apps`. Enabling it sends the visible app
  names to every client of the loopback WebSocket, including other local user
  accounts; full paths and window titles are not sent.
- Click to focus a workspace; wheel to cycle. With `monitor_exclusive: true`,
  wheel targets the monitor under the cursor. With `false`, wheel cycles globally.
- Shared workspace numbering and per-monitor workspaces. The latter use unique
  internal names (`m<monitor-handle>-w<number>`) while displaying friendly labels.
- Reconnect after restarting Astur, and hot enable/disable/port changes.

## Layout and workspace state

Astur adds its own fields to `query monitors`. YASB's GlazeWM widget ignores
them and its service does not pass them to QML, so a widget that needs them
opens its own connection (`import QtWebSockets`).

| On | Field | Meaning |
|---|---|---|
| monitor | `x`, `y`, `width`, `height` | The whole monitor, in physical pixels: match it to your bar's screen. |
| monitor | `tiling` | `false` while tiling is toggled off (one switch for all monitors). |
| workspace | `layout` | `dwindle`, `master`, `columns`, `rows`, `grid`, `monocle`, `scrolling`, `scrolling_vertical`, `mosaic` or `floating`. |
| workspace | `icon` | Its `workspace_icons` entry, `""` when it has none. The icon does not affect `displayName`. |
| workspace | `windows`, `empty` | Number of windows on the workspace, tiled and floating, minimised ones and those of a hidden workspace included (a toggled-away scratchpad is not), and whether that is zero. |

Beside `monitors`, `layout_cycle` lists the layouts `next` / `previous` step
through, in order, for a widget's own layout menu.

The monitor's current layout is that of its child with `isDisplayed: true`.
Send `sub -e workspace_updated`, then `query monitors` after the subscription
reply and after every `event_subscription` message: any change to these fields
(layout keys, hotkeys, the pipe, a bar click, a config reload) sends one. No
polling is needed.

```json
{"type": "workspace", "name": "2", "isDisplayed": true, "hasFocus": true,
 "layout": "mosaic", "icon": "", "windows": 0, "empty": true, "children": []}
```

A widget changes a layout over the same connection:

- `command layout next` / `command layout previous` step through `layout_cycle`
  (every layout when it is empty), on the focused monitor's shown workspace.
- `command layout <name>` sets that layout, in the cycle or not.
- Add `--workspace <name>` (the `name` from `query monitors`) to step that
  workspace instead, on any monitor, shown or hidden. Focus does not move and no
  workspace is switched.

The reply has `"success": false` for an unknown workspace, command or option.
`"success": true` means the command was queued, not that the layout changed (a
screen may leave in between): the change itself arrives as `workspace_updated`.

Scripts can ask the named pipe instead (`ipc_enabled = true`, whatever the
status bar is): send `layouts`, read one line, `ok ` followed by this JSON
(shown wrapped), or `error layouts not ready` during startup.

```json
{"tiling": true, "layout_cycle": ["scrolling", "mosaic"], "monitors": [
  {"monitor": 1, "handle": 65537, "x": 0, "y": 0, "width": 2560, "height": 1440,
   "focused": true, "active_workspace": 1, "layout": "scrolling", "empty": false,
   "workspaces": [
     {"workspace": 1, "layout": "scrolling", "icon": "", "windows": 3, "empty": false}]}]}
```

`monitor` counts from 1, leftmost first. `workspace` is the number the bar
shows: global in shared mode, per monitor with `per_monitor`. A reply sent in
the same message as a `layout` command may still show the previous layout.

Only the workspace widget is supported. This is not a full GlazeWM API: binding
modes, tiling-direction controls, other commands, and window titles are not
exposed. Window entries still carry empty title, class and process fields;
process names appear only in `displayName` when `yasb_workspace_process_names`
is enabled. Unsupported commands return a failure response.

The server binds **127.0.0.1 only**, rejects browser Origin headers, and caps
clients/messages/buffers. Like GlazeWM's local WebSocket model, native local
processes can connect without a token, read workspace/window handles, and switch
workspaces. When `yasb_workspace_process_names` is enabled they can also read the
visible app names in workspace labels. The port has no per-user authentication,
so other local accounts may connect too. This is separate from Astur's
owner-only named pipe. Do not proxy the port to other machines. Binding errors
are recorded in Astur's log. The server also runs when RSB is the status bar
(the default for new installs since 3.0): RSB reads Astur's workspaces through
it, on the same port.

Protocol checked against [YASB's client](https://github.com/amnweb/yasb/blob/5520b42b769d0136929a33eab5460d19f4f3f405/src/core/widgets/services/glazewm/client.py).
Loopback protocol tests cover subscriptions, state updates, switching commands,
reconnects, incomplete handshakes, and browser rejection. Visual styling and
mixed-monitor behavior should also be checked in your installed YASB version.
