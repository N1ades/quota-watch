# Quota Watch

![Platform: Windows 11](docs/badge-platform.svg) ![Rust: 2024](docs/badge-rust.svg) ![Binary Size: ~1.2 MB](docs/badge-binary.svg) ![Idle Tray RAM: ~1–2 MiB](docs/badge-ram.svg) ![License: MIT](docs/badge-license.svg)

Lightweight native Windows 11 **Liquid Glass** desktop utility and system-tray monitor for shared **Google Antigravity** quotas (`Gemini` and `Claude/GPT`, 5-hour & weekly pools).

Tracks how much quota **you** used on this PC vs **other devices**, syncs live per-member usage across multiple PCs via a **zero-knowledge end-to-end encrypted** Rust relay, monitors real-time chat context & cache misses, splits monthly subscription costs fairly, and updates itself safely from verified GitHub Releases.

<p align="center">
  <img src="docs/preview-overview-dark.png" alt="Quota Watch — Overview (Dark Liquid Glass)" width="100%"/>
</p>

---

## Features

### Native Windows 11 Apple Liquid Glass UI
- **Capture-safe live Windows 11 desktop GPU refraction**: Frameless rounded Windows 11 window (`DWMWCP_ROUND`) using a hidden click-through `HostBackdropBrush` lens captured via borderless zero-copy `Windows.Graphics.Capture` into a D3D11 5-level bicubic mipmap pyramid and full `MasterKPG/rust-glass` optical shader (continuous Apple squircle/capsule SDFs, quarter-circle bevel + outer ring + raised-shoulder pinch, Cauchy RGB spectral chromatic dispersion with 8-step supersampling, directional caustics, dual-profile specular rims, tinted drop shadows, live modal dashboard refraction, native `HTCAPTION` live-refracting drag, and a crystal-clear chart magnifying loupe). Because the main window never uses `WDA_EXCLUDEFROMCAPTURE`, it stays **100% visible in Discord screenshare, OBS, Windows Snipping Tool (`Win+Shift+S`), and `PrintScreen`**, alongside a one-click **`Copy glass shot` (`Ctrl+Shift+S`)**.
- **Configurable Appearance & Optics Studio**: 6 theme presets (`Dark`, `Light`, `Violet`, `Rose`, `Ocean`, `Forest`), 2D HSV Saturation×Brightness color picker + rainbow Hue spectrum + 12 quick swatches + Hex/WCAG readout, Accent Hue Shift (`-180°..+180°`), 4 one-click optical presets (`Clear`, `Frost`, `Prism`, `Subtle`), live sliders for **Background opacity**, **Background blur**, **Refraction**, **Dispersion (RGB prism)**, and **Glass depth & rim**, UI Scale (`75%–150%` or `Ctrl + Mouse Wheel`), **Live desktop refraction (GPU)**, **Reduce Transparency**, and **Reduce Motion**.
- **Minimal footprint**: Single ~1.2 MB native Windows x64 executable with zero external runtime dependencies. The GPU/UI child process exits completely when closed to the system tray, leaving the background tray daemon at ~1–4 MiB RAM and 0% idle CPU.

### Zero-Knowledge Multi-PC Team Sync
- **Live per-member visibility**: Install Quota Watch on multiple PCs sharing a plan and enter the same **Group code** (`QW-XXXX-XXXX-XXXX-XXXX`). Everyone immediately sees each member's live 5h & weekly usage, burn rate, tokens, online presence, and reconciled pool breakdown.
- **End-to-end encrypted**: All keys (`room_id`, `auth_token`, and 256-bit AES-GCM key) are derived locally using `HKDF-SHA256` via Windows CNG (`bcrypt.dll`). The relay never sees your Group code or plaintext payloads.
- **Minimal metadata**: Only quota percentages, burn rates, turns, and token counts are shared — never chat titles, prompts, or emails.
- **Self-hostable Rust relay included**: Defaults to `https://quota.nyades.dev`, or point the Relay URL to your own instance of the lightweight Rust server in [`server/`](server/) (~1 MiB container RAM).

<p align="center">
  <img src="docs/preview-team-dark.png" alt="Quota Watch — Encrypted Multi-PC Team Sync" width="49%"/>
  <img src="docs/preview-billing-dark.png" alt="Quota Watch — Monthly Billing Split" width="49%"/>
</p>

### Accurate Attribution, Cache Telemetry & Monthly Billing
- **Automatic You vs Family split**: Reads Antigravity's local `language_server` endpoint and local conversation telemetry to subtract your local turns from shared quota drops, handling 5-minute backend cache lag and premature reset glitches cleanly.
- **Weekly 5h slices & runway forecasts**: Visualizes weekly consumption in 5-hour session blocks with a `D1–D7` ruler, empirical token cost (`%/1M`), and pace verdicts (`OK`, `TIGHT`, `OUT IN ...`).
- **Active chats & cache-miss alerts**: Sortable live table (`CHAT`, `CTX`, `TIME`, `STEPS`, `FRESH`, `CACHE`, `OUT`, `IMG`, `MISS`, `SHARE`), context growth chart, and actionable cache-miss alerts.
- **Fair monthly billing split**: You pay your usage, Family pays theirs, unused quota before reset is split 50/50, with configurable **Pool weight**, **Prior split**, **To date vs Full month** modes, Family transfer ledger, and one-click receipt copy.

### Verified Portable Auto-Updates
- Checks [`N1ades/quota-watch` GitHub Releases](https://github.com/N1ades/quota-watch/releases) for newer stable Windows x64 builds.
- Enforces strict repository origin, HTTPS asset redirect allowlist, GitHub `sha256:` digest match, PE x64 (`0x8664`) verification, and non-elevated private user-folder ACLs.
- Stages a helper binary that performs an atomic `ReplaceFileW` swap, verifies `--update-identity` and live `--update-health` startup acknowledgement, and **automatically rolls back** if anything fails.

<p align="center">
  <img src="docs/preview-overview-light.png" alt="Quota Watch — Light Clear Apple Liquid Glass" width="49%"/>
  <img src="docs/preview-appearance.png" alt="Quota Watch — Appearance & Apple Liquid Glass Optics Studio" width="49%"/>
</p>

---

## Installation

1. Download **`Quota-Watch-Windows-x64.exe`** (standalone portable binary) or **`Quota-Watch-Windows-x64.zip`** (portable bundle with `LICENSE`, `README.txt`, third-party notices, and `SHA256SUMS.txt`) from [GitHub Releases](https://github.com/N1ades/quota-watch/releases/latest).
2. Place it in a private user folder such as `%LOCALAPPDATA%\Programs\QuotaWatch\Quota Watch.exe` (required for verified self-updates).
3. Launch it. Closing the window minimizes cleanly to the system tray; toggle **Start with Windows** in **Options** or from the tray right-click menu.

Local settings, quota history, weekly cycles, billing transfers, and sync config are persisted in `%LOCALAPPDATA%\Quota Watch\`.

---

## Building from Source

Requires Windows 10/11 (x64) and Rust (`edition = 2024`, stable MSVC toolchain):

```powershell
# Run all desktop unit, crypto, sync, billing, updater, and Liquid Glass UI tests
cargo test --locked --release

# Build and package verified Windows x64 distribution into dist/
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=workspace"
cargo build --locked --release --bin quota-watch
./scripts/package-windows.ps1
```

### Self-Hosting the Sync Relay Server (`server/`)

The zero-knowledge encrypted relay in [`server/`](server/) is a standalone Rust (`axum` + `tokio`) binary that uses < 1 MiB RAM and runs in a read-only scratch container:

```bash
cd server
cargo test --release
docker compose up -d --build
```

Expose port `8790` behind HTTPS (e.g. Caddy, Nginx, or Cloudflare Tunnel) and set **Relay server URL** in Quota Watch's **Team sync** tab.

---

## CLI Commands

| Flag | Description |
| --- | --- |
| *(none)* | Start tray monitor and open the Liquid Glass dashboard |
| `--background` | Start directly in the system tray without opening the window |
| `--register` / `--unregister` | Add or remove current-user Windows login startup entry |
| `--status` | Exit `0` if startup entry is active, `2` if not |
| `--probe` | One-shot diagnostic poll written to `%LOCALAPPDATA%\Quota Watch\last-probe.txt` |

---

## License

Released under the [MIT License](LICENSE). Bundled symbol glyph subset (`assets/BeyondSymbols.ttf`) is licensed under the Bitstream Vera / DejaVu license ([`assets/LICENSE-DejaVu.txt`](assets/LICENSE-DejaVu.txt)).
