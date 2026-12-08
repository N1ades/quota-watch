# Quota Watch

<p>
  <img src="docs/badge-platform.svg" alt="Platform: Windows 11" />
  <img src="docs/badge-rust.svg" alt="Rust: 2024" />
  <img src="docs/badge-binary.svg" alt="Binary: ~885 KB" />
  <img src="docs/badge-ram.svg" alt="Tray RAM: ~1-2 MiB" />
</p>

Lightweight native Windows desktop utility and system-tray monitor for shared **Google Antigravity** family quotas (5-hour and weekly pools across **Gemini** and **Claude/GPT**). Automatically separates your local PC spend from shared family spend, slices weekly usage by 5-hour sessions, and forecasts whether each pool will last until its next reset.

Built in Rust with `minifb` + `tiny-skia` + `ab_glyph` and the **Nyades** flat `0px`-radius studio-instrument design system (live-themed Windows 11 DWM titlebar, square corners, custom tray menu, and zero unstyled native OS controls).

![Quota Watch — Dark theme](docs/preview-dark.png)

---

## Features

- **Automatic You vs. Family Attribution** — Correlates Antigravity's local `RetrieveUserQuotaSummary` telemetry (7-decimal remaining fractions and reset timestamps) against local PC conversation logs (`transcript.jsonl` + `.db-wal` in-flight deferral) so drops while your PC is idle or offline are attributed directly to **Family**.
- **5-Hour Weekly Session Slices + Day Ruler** — Breaks the **Weekly Limit** bar chronologically into discrete 5-hour window blocks (`You` + `Family`) separated by crisp cutouts ahead of hatched **Prior** baseline, paired with a `D1`–`D7` daily-budget scale ruler, a live cycle-pace caret, and interactive hover readouts per 5-hour block.
- **Runway Forecast (`OK` / `TIGHT` / `SHORT` / `OUT`)** — Blends cycle-average burn with recent live burn (with early-cycle damping after fresh resets) to project remaining quota at reset, depletion countdown, and safe hourly burn budget (`max X/h`). Surfaced inside each gauge card, the all-pools table (`FIT` column), the tray tooltip, and `Copy summary`.
- **Per-Chat Live Telemetry & Cache-Miss Monitor** — Tracks every active conversation's real-time context size (`CTX`), time span, step count, fresh uncached input, cached tokens, output tokens, image count, prefix cache misses (`>= 30k` fresh input with `< 75%` cache hit), and cost-weighted quota share (`SHARE`), highlighting bloated contexts and surfacing actionable cache-miss alerts in the dashboard and tray tooltip.
- **Empirical Token Pricing** — Displays live calibrated token costs (`wk %/1M`, `5h %/1M`, and uncached-equivalent `fresh %/1M`) inside the gauge footers and the **Active chats** header.
- **Interactive Quota & Context Timeline (`5h` / `24h` / `7d`)** — Switch between **Quota** (5h/weekly remaining curves, You/Family drop bars, and top-edge red cache-miss ticks) and **Context** (live per-chat context growth curves for top 4 chats with red cache-miss markers and a `200k` compact guide line), both with hover crosshair readouts.
- **Live UI Scaling (`50%`–`200%`)** — Segmented `[ − | 100% | + ]` header stepper, 2×6 preset popup, and `Ctrl + +` / `Ctrl + -` / `Ctrl + 0` / `Ctrl + Wheel` shortcuts with proportional monitor-clamped Win32 window resizing and crisp native-resolution font re-rasterization.
- **Nyades Theme System & Full Windows 11 Chrome** — Ships 6 built-in presets (`Dark`, `Light`, `Violet`, `Rose`, `Ocean`, `Forest`) plus `Custom` (4-color RGB sliders + `#RRGGBB` hex editor). Live-themes the Windows 11 titlebar (`DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`, `DWMWA_BORDER_COLOR`, `DWMWA_USE_IMMERSIVE_DARK_MODE`), enforces square `0px` outer corners (`DWMWCP_DONOTROUND`), embeds a supersampled multi-size app icon, and renders a custom borderless tray popup.
- **Ultra-Low Footprint Architecture** — Single `~938 KB` `.exe` with a zero-timer Win32 tray host (`~1–2 MiB` working set, `FindFirstChangeNotificationW` directory watchers, delay-loaded `GDI32.dll` / `ADVAPI32.dll` / `dwmapi.dll`) that spawns temporary `--window-child` and `--menu-child` processes over anonymous pipes and tears down the renderer completely when hidden to tray.

---

## Theme & Responsive Previews

| Ocean Theme (Wide 2-Column) | Light Theme (Compact 520px) |
| :---: | :---: |
| ![Ocean wide preview](docs/preview-ocean.png) | ![Light compact preview](docs/preview-light-compact.png) |

---

## How Attribution Works

Antigravity's local language server daemon (`%USERPROFILE%\.gemini\antigravity\daemon\hub_*.json`) exposes exact remaining fractions and `resetTime` timestamps for `gemini-5h`, `gemini-weekly`, `3p-5h`, and `3p-weekly` (cached server-side for ~5 minutes). Meanwhile, local requests made on this PC are streamed from `%USERPROFILE%\.gemini\antigravity\brain\*\.system_generated\logs\transcript.jsonl` via a zero-AST byte scanner.

Quota Watch classifies every quota change deterministically:

1. **Zero local turns in the cache window** (online or overnight while offline) → **100% Family**.
2. **Active local turns online** (anchored to `last_change_ts` to absorb Antigravity's ~5-minute cache lag, with `.db-wal` deferral so slow thinking turns aren't blamed on Family) → **You**.
3. **Offline gap (`> 15 min`) with local turns** or **pre-existing usage before tracking started** → **Prior** (hatched grey). If a pool already had usage on first launch while this PC had `0` local turns since `resetTime - window`, it is immediately attributed to **Family**.
4. **Rolling weekly recovery** (remaining increases while `resetTime` stays unchanged) → trims oldest **Prior** first without triggering a false cycle reset.

---

## Controls, Shortcuts & CLI

| Input / Command | Action |
| :--- | :--- |
| **Tray left-click** | Open or focus the Quota Watch dashboard |
| **Tray right-click** | Open themed tray popup (**Open**, **Start with Windows**, **Quit**) |
| **`−` / `+` or `Ctrl + -` / `Ctrl + =`** | Step UI scale (`50%`–`200%`, layout-independent scancodes) |
| **`Ctrl + 0`** | Reset UI scale to `100%` |
| **`Ctrl + Mouse Wheel`** | Zoom UI scale up / down |
| **Click scale `%`** | Open 2×6 scale preset picker (`50%`–`200%`) |
| **Hover weekly bar / timeline** | Inspect individual 5-hour weekly slices or timeline drops |
| **`quota-watch.exe --background`** | Start minimized directly to the Windows notification area |
| **`quota-watch.exe --register` / `--unregister`** | Add or remove the `HKCU\...\Run\QuotaWatch` startup entry |
| **`quota-watch.exe --status`** | Check startup registration (`0` = enabled, `2` = disabled) |
| **`quota-watch.exe --probe`** | Run a one-shot headless poll and write `%LOCALAPPDATA%\Quota Watch\last-probe.txt` |

Persistent configuration and history are stored atomically in `%LOCALAPPDATA%\Quota Watch\`:
- `settings.ini` — Theme preset, custom colors, `poll_secs`, `grace_secs`, `ui_scale`, active group/range, and filter state.
- `history.tsv` — Compact append-only timeline points (`P`) and attributed events (`E`), auto-compacted beyond 7 days.

---

## Architecture

```text
src/
├── main.rs         # CLI dispatch (--background, --window-child, --menu-child, --register, --probe)
├── tray.rs         # Single-instance Win32 tray host, DWM chrome + DWMWCP_DONOTROUND, window sizing
├── runtime.rs      # Background collector thread + Win32 directory watchers + generation counter
├── antigravity.rs  # Local daemon discovery (hub_*.json) + Connect HTTP RetrieveUserQuotaSummary client
├── local_logs.rs   # Incremental streaming byte scanner for transcript.jsonl + .db-wal activity check
├── tracker.rs      # Attribution state machine, 5h weekly slices, runway forecasts, history.tsv replay
├── ui_pipe.rs      # Length-prefixed anonymous-pipe IPC with generation-checked snapshot polling
├── window.rs       # Event-driven minifb window loop (MsgWaitForMultipleObjects) + scaling & shortcuts
├── layout.rs       # 96-DPI responsive layout engine (520px compact ↔ 860px+ 2-column)
├── widgets.rs      # Focus, hover, sliders, Theme/Color/Scale popups, keyboard navigation
├── scene.rs        # Vector UI renderer (gauges, 5h weekly slices, timeline chart, tables, popups)
├── canvas.rs       # tiny-skia + ab_glyph rasterizer with glyph cache and DPI/UI scaling
├── popup.rs        # Borderless themed right-click tray menu child process
├── theme.rs        # 6 Nyades presets + Custom 4-color palette & secondary accents
├── config.rs       # Settings parser/encoder + atomic save
├── startup.rs      # HKCU Run registry toggle, local UTC offset, working-set trim
├── json.rs         # Zero-dependency minimal JSON parser
├── time_util.rs    # RFC-3339 parser, local timestamp/countdown/token formatters
└── ids.rs          # Control & popup widget identifiers
```

---

## Build, Test & Install

Requires Rust (`edition = "2024"`) on Windows 10/11 (MSVC toolchain).

```powershell
# Run full unit, layout collision, attribution, forecast, IPC, and offscreen render tests
cargo test --release

# Build optimized single-file release executable (~885 KB)
cargo build --release

# Optional: export offscreen BMP visual audit renders during tests
$env:QUOTA_WATCH_RENDER_DIR = ".\renders"
cargo test --release
```

To install locally and enable Windows startup:

```powershell
$dst = "$env:LOCALAPPDATA\Programs\QuotaWatch"
New-Item -ItemType Directory -Force -Path $dst | Out-Null
Copy-Item -Force ".\target\release\quota-watch.exe" "$dst\quota-watch.exe"
& "$dst\quota-watch.exe" --register
Start-Process "$dst\quota-watch.exe"
```
