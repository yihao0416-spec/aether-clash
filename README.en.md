<div align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="96" height="96" alt="Aether Clash" />
  <h1>Aether Clash</h1>
  <p>A lightweight, refined open-source proxy client built with <strong>Tauri 2 + Svelte 5 + Rust</strong>, powered by <strong>mihomo</strong>.</p>
  <p>
    <a href="https://github.com/yihao0416-spec/aether-clash/releases/latest">
      <img src="https://img.shields.io/github/v/release/yihao0416-spec/aether-clash?style=flat-square&label=Release" alt="Latest Release" />
    </a>
    <img src="https://img.shields.io/badge/Platform-Windows%20x64-0078D6?style=flat-square" alt="Platform Windows x64" />
    <a href="LICENSE">
      <img src="https://img.shields.io/badge/License-GPL--3.0-blue?style=flat-square" alt="License GPL-3.0" />
    </a>
    <a href="https://github.com/yihao0416-spec/aether-clash/actions/workflows/release.yml">
      <img src="https://img.shields.io/github/actions/workflow/status/yihao0416-spec/aether-clash/release.yml?style=flat-square&label=Build" alt="Release Workflow Status" />
    </a>
  </p>
  <p><a href="README.md">简体中文</a> · <strong>English</strong></p>
  <p>
    <a href="#download--install">Download &amp; Install</a> ·
    <a href="#features">Features</a> ·
    <a href="#build-from-source">Build from Source</a> ·
    <a href="#project-structure">Project Structure</a> ·
    <a href="#license--disclaimer">License &amp; Disclaimer</a>
  </p>
</div>

## Overview

**Aether** derives from the pure upper air of Greek mythology and the classical transparent transmission medium in physics. `Aether Clash` provides a thin, reliable, ready-to-use desktop shell around the open-source **mihomo** proxy kernel.

> **Disclaimer**: This repository provides open-source proxy client software only. It **does not include, provide, or promote any subscription links or proxy nodes**. Please use it strictly in compliance with local laws and regulations.

## Features

- **Lightweight Resident Architecture**: Built on Tauri 2 + Rust + Svelte 5 with no heavy UI or charting libraries. Closing the main window destroys the WebView while leaving only the tray process and proxy kernel running. Windows releases are compiled with `+crt-static`, requiring no extra VC++ Redistributable.
- **System Proxy & Built-in TUN Modes**: Managed by a mutually exclusive state machine (`Direct / System Proxy / TUN`). The bundled `aether-service` background service installs and starts automatically with a single on-demand UAC prompt when TUN is first enabled. On stop or unexpected exit, system proxy fields are restored precisely by ownership.
- **Subscription Management & Local Migration**: Supports subscription URLs, pasted Clash YAML / Base64 / node URIs, and manual scanning to migrate profiles from other local Clash-compatible clients (FlClash, Clash Verge / Nyanpasu, Mihomo Party, Clash for Windows), automatically backfilling source subscription URLs to refresh live quota and expiry. Includes immutable version isolation, custom YAML overrides, staging validation, and automatic rollback on failure.
- **Bento Dashboard & Floating Widgets**: A 12-column customizable dashboard supporting reordering, resizing, and visibility toggles. Ships with two floating widget styles — a liquid crystal orb and a compact cat-ear speed widget — expandable for quick node switching and latency testing with remembered positions. Customizable themes include follow-system, light, dark, AMOLED pure black, 10 color presets, borders, corner radius, density, font scale, and motion preferences.
- **Traffic Statistics & Real-Time Monitoring**: Persists session, today, 7-day, and lifetime traffic locally with rankings by node, domain, and rule. Includes live connections, system connections, redacted kernel logs, and customizable service connectivity probes that can be pinned to the dashboard.
- **In-App Updates & Redacted Diagnostics**: Checks GitHub Releases with SHA-256 verification and restart-to-update support (with rollback protection on interruption). Supports mihomo kernel version checks and hot-swapping, plus one-click export of field-level redacted and self-checked diagnostic bundles.

## Download & Install

Grab the latest release from [GitHub Releases](https://github.com/yihao0416-spec/aether-clash/releases/latest).

### Windows x64 Packages

| File | Type | Description |
| --- | --- | --- |
| `AetherClash-<version>-setup.exe` | NSIS Offline Installer | **Recommended**. Bundles the mihomo kernel, 5 Geo databases, and the offline WebView2 Runtime for out-of-the-box use. |
| `AetherClash-win-x64.zip` | Portable Archive | Extract and run (includes kernel and Geo databases); requires WebView2 Runtime on the system. |

### Platform Support

| Platform | Status |
| --- | --- |
| Windows x64 | Released and available |
| macOS / Linux | Planned (`aether-core` is decoupled for cross-platform use) |
| Android / iOS | Planned |

> **Tip**: If an abnormal exit leaves stale system proxy settings behind, run `AetherClash.exe --reset-proxy` from the command line, or reset it under **Settings → Diagnostics & Troubleshooting**.

## Build from Source

### Prerequisites

- **Rust**: `stable` toolchain (see [rust-toolchain.toml](rust-toolchain.toml))
- **Node.js & pnpm**: for building the Svelte 5 frontend
- **MSVC Build Tools + Windows 10/11 SDK**: for native Windows compilation and linking
- **NSIS**: required only when building `setup.exe`

### Common Commands (PowerShell)

```powershell
# 1. Install frontend dependencies, type-check, build, and run unit tests
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop run check
pnpm --dir apps/desktop run build
pnpm --dir apps/desktop test

# 2. Run Rust workspace tests (single-threaded to avoid fixed-port contention)
cargo test --locked --workspace -- --test-threads=1

# 3. Build static-CRT binaries locally into publish/ (preserves user data)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-publish.ps1

# 4. Package full release artifacts (ZIP / NSIS installer / latest.json / SHA256SUMS.txt)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-release.ps1 -Tag vX.Y.Z
```

> Release binaries for mihomo and Geo databases are not committed to Git. `scripts/fetch-core.ps1` and `scripts/fetch-geo.ps1` fetch and verify them via SHA-256 against [cores.lock.json](cores.lock.json) and [scripts/release-resources.lock.json](scripts/release-resources.lock.json).

## Project Structure

```text
aether-clash/
├─ Cargo.toml                  # Rust workspace configuration
├─ cores.lock.json             # Pinned proxy kernel version and official SHA-256 checksums
├─ rust-toolchain.toml         # Rust toolchain specification
├─ LICENSE                     # GPL-3.0-only license text
├─ THIRD-PARTY-NOTICES.md      # Third-party component and data attribution notices
├─ crates/
│  ├─ aether-core/             # Shared core (subscription parsing, version store, state machines, controller, redaction)
│  ├─ aether-sys/              # Platform bridge (WinHTTP, proxy policy, autostart, named pipe, FFI)
│  └─ aether-service/          # Windows TUN elevated background service (protected Named Pipe)
├─ apps/desktop/
│  ├─ src/                     # Svelte 5 + TypeScript frontend
│  └─ src-tauri/               # Tauri 2 host (tray, windows, IPC, kernel & update management)
├─ scripts/                    # Build, verification, asset fetching, and NSIS packaging scripts
└─ release-notes/              # Per-version release notes
```

Early architecture research and design archive: [docs/architecture-proposal.md](docs/architecture-proposal.md)

## License & Disclaimer

- Licensed under **[GPL-3.0-only](LICENSE)**.
- Acknowledgements:
  - [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo) (proxy kernel, GPL-3.0)
  - [MetaCubeX/meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) (Geo databases and rule sources)
  - [Tauri](https://tauri.app/) and [Svelte](https://svelte.dev/)
- Full attribution and licensing details for the kernel, Wintun, GeoIP/ASN (including MaxMind GeoLite2 terms), and WebView2 are documented in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
