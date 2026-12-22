# Make the bar yours, step by step

This makes a preset of your own: a copy of one of ours that you change
completely, layout, every colour, gap, font and shape, plus a widget you write
yourself. Save a file and the bar changes at once. A mistake shows on the bar as
a red plate with the file and line, and the last good version stays until you fix
it. Our presets stay as shipped, so you can always switch back.

Everything here is in [the authoring guide](authoring.md) in full.

## 1. Make your own preset

In Astur: **Settings > Status bar**, **Apply** the **Default** card (the steps
below use Default's files), then **Your own preset > Make my own**. It copies the
preset in use into RSB's folder as `presets\custom.toml` and
`presets\custom.css`, switches the bar to it (the **Custom** card says *In use*)
and opens the folder. The bar looks the same: it is an exact copy.

On its own: `rsb eject --preset default`, then `preset = "custom"` in `bar.toml`.

| File | What it sets |
|---|---|
| `presets\custom.toml` | the layout: which widgets go where, the height, widget options (a program to run, `exec`, `click`, `command` or `record_command`, counts only in `bar.toml`) |
| `presets\custom.css` | the whole look: every colour, gap, font and shape |
| `widgets\` | widgets you write in Luau |

Any text editor works. For autocomplete, open RSB's folder in VS Code with the
**Luau Language Server** extension; the folder is already set up for it.

## 2. Layout: `custom.toml`

The `[[bar]]` table near the top is the bar. Change these lines in it, and save:

```toml
height = 40
left = ["workspaces", "title"]
center = ["clock", "dashboard", "date"]
right = ["cpu", "memory", "battery", "power"]
```

and under `[widget.clock]`, show the seconds:

```toml
format = "HH:mm:ss"
```

- `left`, `center` and `right` list the widgets in each part of the bar. The
  built-ins: `workspaces title clock date cpu memory battery volume network media
  text status tray record dashboard power`.
- `power` draws nothing: it is the power menu the dashboard button opens. Keep
  `dashboard` somewhere on the bar, or the dashboard and the power menu can't be
  opened.
- `center_on = "dashboard"` puts the dashboard button in the exact middle of the
  bar. Without `dashboard` in `center`, the centre group is centred as a whole;
  `center_on = "clock"` puts the clock in the middle instead.
- `floating = true` with `margin = 12` detaches the bar from the screen edge.
- A value that seems to do nothing is set in `bar.toml` too: Settings' Position
  and Height rows write there. Click that row's reset arrow in Settings.

## 3. Look: `custom.css`

The whole look is in this file. Places to start (find them with Ctrl+F):

- **Colours:** the `@media (prefers-color-scheme: dark)` block at the top sets the
  dark theme's colours, the `light` block below it the light theme's. `--seg0`
  to `--seg2` are the three segment shades (each also has a `-hover` and a
  `-press` shade), `--fg` is the text and `--muted` the quieter text. Try these
  in the dark block:

  ```css
  --seg0: #2b2d42;
  --seg1: #3a3d5c;
  --seg2: #4a4e74;
  --fg: #edf2f4;
  ```

- **Gaps:** in the `bar {` rule, `padding: 10px 7px 0 10px;` is the top, right,
  bottom and left: the 10 px gap above the segments, and the sides. Try
  `padding: 4px 40px 4px 40px;`.
- **Font:** the same rule: change `font-family: "JetBrains Mono", monospace;` to
  `font-family: "Segoe UI";`, and `font-size: 14px;` to the size you want.
- **Space between segments:** add `zone#right { gap: 8px; }` at the end.
- **Accent:** `--accent` is the centre button. An accent picked in Settings
  wins over it; to use your own, click the Accent row's reset arrow.

## 4. Your own widget

Make a folder `my` inside `widgets`, and in it a file `focus.luau`:

```lua
--!strict
local rsb = require("@rsb")

-- Seconds since midnight.
local function sec(t: rsb.Time): number
    return t.hour * 3600 + t.minute * 60 + t.second
end

return rsb.widget {
    options = { minutes = 25 },
    setup = function(props, ctx)
        local now = rsb.clock("second")  -- ticks every second, and at once after sleep
        local started = rsb.state(-1)    -- second it started; -1 = not running

        return rsb.row {
            class = function()
                return if started.value >= 0 then "item button running" else "item button"
            end,
            rsb.icon "clock",
            rsb.text {
                text = function()
                    if started.value < 0 then
                        return `{props.minutes}m`
                    end
                    local gone = (sec(now.value) - started.value) % 86400
                    local left = props.minutes * 60 - gone
                    if left <= 0 then
                        return "done"
                    end
                    return string.format("%02d:%02d", left // 60, left % 60)
                end,
            },
            -- A click starts it; another click stops it.
            on_click = function()
                started.value = if started.value < 0 then sec(now.value) else -1
            end,
        }
    end,
}
```

It is a focus timer: `25m` on the bar, a click counts down, another click stops.

- `options` are what the TOML can change, with their defaults.
- `rsb.state` is a value that, when set, redraws whatever read it.
- A function given as a prop (`class`, `text`) re-runs when a value it read
  changes, so the text follows the clock and the click.
- `item` and `button` are the classes the built-in widgets use, so yours gets the
  same segment shape and hover.

Put it on the bar: in `custom.toml`, change the `right` line to

```toml
right = ["my/focus", "cpu", "memory", "battery", "power"]
```

and give it its option at the end of the file:

```toml
[widget."my/focus"]
minutes = 25
```

Colour it while it runs, at the end of `custom.css`:

```css
widget.my-focus .item.running { color: #ffb703; }
```

A widget's name with `/` written as `-` is its CSS class. Set `minutes = 1` to
see `done` without waiting.

## 5. Change a built-in widget

**Settings > Status bar > Customise a widget**, pick **Clock**. That copies the
built-in clock to `widgets\clock.luau`, and your copy now runs instead of it.
Open it, find these two lines near the end:

```lua
class = if acts then "item clock button" else "item clock",
label,
```

and add an icon between them:

```lua
class = if acts then "item clock button" else "item clock",
rsb.icon "clock",
label,
```

Save: the clock gets an icon. A changed built-in widget runs on every preset,
ours too; delete `widgets\clock.luau` to get the built-in back.

## 6. Yours and ours

- In Settings, **Apply** on the **Default** card gives our bar as shipped (a
  built-in widget you changed in step 5 still runs until you delete its copy),
  and on the **Custom** card yours. The Custom card's picture is your bar; it is drawn
  again when you come back to Settings after an edit.
- A mistake in your files: the bar keeps your last good version and shows the
  file and line, and the Custom card says what is wrong. Fix the line and save,
  or Apply another card meanwhile.
- To start again: pick another preset, delete `presets\custom.toml` and
  `custom.css`, then **Make my own**.
- `bar.toml` and `style.css` sit on top of every preset, yours and ours:
  Settings' Position, Height and Accent rows write there.
