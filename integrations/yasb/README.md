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
  filtering. YASB reads icons from the real window handles.
- Click to focus a workspace; wheel to cycle. With `monitor_exclusive: true`,
  wheel targets the monitor under the cursor. With `false`, wheel cycles globally.
- Shared workspace numbering and per-monitor workspaces. The latter use unique
  internal names (`m<monitor-handle>-w<number>`) while displaying friendly labels.
- Reconnect after restarting Astur, and hot enable/disable/port changes.

Only the workspace widget is supported. This is not a full GlazeWM API: binding
modes, tiling-direction controls, arbitrary commands, and window title/process
metadata are not exposed. Unsupported commands return a failure response.

The server binds **127.0.0.1 only**, rejects browser Origin headers, and caps
clients/messages/buffers. Like GlazeWM's local WebSocket model, native local
processes can connect without a token, read workspace/window handles, and switch
workspaces. This is separate from Astur's owner-only named pipe. Do not proxy the
port to other machines. Binding errors are recorded in Astur's log. The server
also runs when RSB is the status bar (the default for new installs since 3.0): RSB reads Astur's
workspaces through it, on the same port.

Protocol checked against [YASB's client](https://github.com/amnweb/yasb/blob/5520b42b769d0136929a33eab5460d19f4f3f405/src/core/widgets/services/glazewm/client.py).
Loopback protocol tests cover subscriptions, state updates, switching commands,
reconnects, incomplete handshakes, and browser rejection. Visual styling and
mixed-monitor behavior should also be checked in your installed YASB version.
