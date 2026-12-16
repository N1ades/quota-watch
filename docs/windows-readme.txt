Quota Watch v@VERSION@ — Portable Windows x64 Distribution
=========================================================

Native Windows 11 Liquid Glass tray monitor, encrypted multi-PC team sync,
cache-miss telemetry, and monthly billing split for Google Antigravity quotas.

Quick Start
-----------
1. Extract "Quota Watch.exe" into a private user folder, for example:
   %LOCALAPPDATA%\Programs\QuotaWatch\Quota Watch.exe
2. Double-click "Quota Watch.exe". It opens in the Liquid Glass dashboard and
   stays in the Windows system tray when closed (~1-4 MiB idle RAM).
3. Optional: enable "Start with Windows" in Options or the tray menu.

Multi-PC Team Sync (Optional, Zero-Knowledge E2E)
-------------------------------------------------
Open the "Team sync" tab, click "Create new code", and share that Group code
with teammates on their own PCs. All keys are derived locally with HKDF-SHA256
and encrypted with AES-256-GCM before leaving your device. Only quota usage
percentages, burn rates, turns, and token totals are synced — never chat
titles, prompts, or personal account data.

You can also point the Relay server URL to your own instance of the included
Rust relay server (`server/` in the repository).

Verified Automatic Updates
--------------------------
Open Options -> Check for updates (or click the version pill in the sidebar).
Updates download only from https://github.com/N1ades/quota-watch/releases,
verify the GitHub SHA-256 digest and Windows x64 PE header, require a private
non-elevated folder, replace atomically via ReplaceFileW, verify startup
health, and automatically roll back if anything fails.

Local Data Folder
-----------------
Settings, history, billing records, and sync configuration are stored in:
  %LOCALAPPDATA%\Quota Watch\

CLI Commands
------------
  --background   Start directly in the system tray without opening the window
  --register     Register startup entry for the current user
  --unregister   Remove startup entry
  --status       Exit 0 if registered, 2 if not registered
  --probe        One-shot Antigravity quota diagnostic probe

License & Third-Party Notices
-----------------------------
Quota Watch is released under the MIT License (see LICENSE).
Third-party crate and symbol font notices are included in licenses\.
Source code: https://github.com/N1ades/quota-watch
