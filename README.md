# Astur — Tiling Window Manager for Windows

A free, portable tiling window manager for Windows 10 and 11, written in Rust.

[![GitHub release](https://img.shields.io/github/v/release/Page011/Astur)](https://github.com/Page011/Astur/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](LICENSE)
[![Website](https://img.shields.io/badge/website-astur.app-366382)](https://astur.app)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)
[![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-0078D6.svg)](https://github.com/Page011/Astur/releases/latest)

![Astur tiling windows with a status bar on a live Windows desktop](https://astur.app/astur-showcase-poster.webp)

> See it in motion: [watch the demo clip](https://astur.app/#showcase) on the website.

## Features

- Windows tile themselves as you open them, in 10 layouts: dwindle, master,
  columns, rows, grid, monocle, scrolling, vertical scrolling, mosaic and floating.
- 10 workspaces, up to 20.
- Hold Alt and drag anywhere on a window to move it, or right-drag to resize it.
- A status bar on every monitor: RSB, which you can restyle, give your own
  widgets ([how](https://github.com/Page011/Astur/blob/main/rsb/docs/tutorial.md))
  or a look someone shared,
  Astur's own bar from 2.5, [YASB](https://github.com/Page011/Astur/blob/main/integrations/yasb/README.md),
  or none. Upgrading from 2.5 keeps the bar you had.
- A launcher with file search, and a system menu for power and Settings.
- A Settings app: changes apply at once. Or edit the commented config,
  `%APPDATA%\Astur\astur.conf`. When `astur-settings.exe` is absent (portable
  build), opening Settings opens `astur.conf` in your default editor.

## Install

Download from the [latest release](https://github.com/Page011/Astur/releases/latest):

- **Installer (recommended):** `Astur-Setup-<version>.exe`. Installs for you
  only, no admin needed, with Settings and RSB. Starts Astur when you sign in
  (untick that if you don't want it).
- **Portable:** `astur-windows-x64.exe`. One file, no Settings app. Put
  `rsb.exe` from the same release next to it for RSB; without it Astur shows its
  own bar. To start it when you sign in, set `auto_launch = true` in `astur.conf`
  (not while it runs as administrator).

Quit: right-click the tray icon > **Quit**, or Alt+Shift+Space > **Setup** >
**Quit Astur**.

> [!WARNING]
> Download Astur and RSB only from this repo's releases. Install a shared status
> bar (a `.rsblook` file) only from the [RSB Showcase](https://astur.app/showcase)
> or someone you trust: it can include widgets, which are code that runs on your PC.

## Keys

Alt is Left Alt. Change it in Settings > Shortcuts.

| Keys | Action |
|---|---|
| Alt + drag | Move a window (right-drag: resize) |
| Alt+Space | Launcher and file search |
| Alt+Shift+Space | System menu: power, Settings, reload |
| Alt+J / Alt+K | Focus next / previous window |
| Alt+arrows | Focus that way (with Shift: move the window); `directional_wrap` cycles at edges |
| Alt+H / Alt+L | Shrink / grow |
| Alt+Y | Next layout |
| Alt+F | Float / tile the window |
| Alt+W | Close the window |
| Alt+1 ... Alt+0 | Workspace 1 to 10 (with Shift: take the window along) |

Every other key and option is in Settings, and commented in `astur.conf`.

Alt+Y steps through the layouts in `layout_cycle`: in Settings > Layout, tick
the corner box of each layout to keep and drag them into order. Widgets and
scripts can read the active layout
([format](integrations/yasb/README.md#layout-and-workspace-state)).

## Build

Needs Windows, [Rust stable](https://rustup.rs) (MSVC) and the Visual Studio C++
Build Tools. Build in PowerShell: in Git Bash, its own `link` can shadow MSVC's.

```powershell
git clone https://github.com/Page011/Astur
cd Astur
cargo build --release    # astur.exe and astur-settings.exe
cd rsb
cargo build --release    # rsb.exe: copy it next to astur.exe
```

Tests and checks: [CONTRIBUTING.md](CONTRIBUTING.md).

## Help

Run `%LOCALAPPDATA%\Programs\Astur\Astur.exe --check` in a terminal (portable:
`astur-windows-x64.exe --check`) and attach the report it saves
(`astur-check.txt`, in the config folder) to an [issue](https://github.com/Page011/Astur/issues).

## Licence

Apache-2.0, see [LICENSE](LICENSE). Created and maintained by **Nigel**. Astur is
an independent project, not affiliated with any other window manager.

## Star History

<a href="https://www.star-history.com/?repos=page011%2Fastur&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=page011/astur&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=page011/astur&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=page011/astur&type=date&legend=bottom-right" />
 </picture>
</a>
