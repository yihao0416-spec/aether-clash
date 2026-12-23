# Third-Party Notices — Aether Clash

Aether Clash is licensed under **GPL-3.0-only** (see `LICENSE`). This file lists the
third-party components that are bundled, linked, or downloaded at runtime, together
with their licenses, copyright holders and source locations.

> Status: milestone M1.1 (revised). No third-party binary is committed to this
> repository. Desktop kernels are fetched by `scripts/fetch-core.ps1` from the lock
> file `cores.lock.json`; mobile kernels are linked at build time (Phase 3/4).
> Before the first public release, re-verify every entry against the upstream
> `LICENSE` file and keep this document in sync.

## 1. mihomo (MetaCubeX/mihomo) — proxy kernel

| Field | Value |
| --- | --- |
| Project | mihomo (formerly Clash.Meta) |
| Pinned version | **v1.19.35** (see `cores.lock.json`) |
| Upstream | https://github.com/MetaCubeX/mihomo |
| Source for the pinned version | https://github.com/MetaCubeX/mihomo/tree/v1.19.35 |
| License | **GPL-3.0** (upstream repository LICENSE; exact variant `only` vs `or-later` is still being verified — tracked in `docs/architecture-proposal.md` appendix A) |
| Copyright | Copyright (C) mihomo / Clash.Meta contributors, and the original Clash authors (Dreamacro et al.) |

Pinned official releases (SHA-256 verified from the GitHub Release page for v1.19.35):

| Platform | Official asset | SHA-256 |
| --- | --- | --- |
| Windows x64 (compatible build) | `mihomo-windows-amd64-compatible-v1.19.35.zip` | `ef7dd4dfd66a3c0f89325b6a69a946ca0962f5419c2e35df70d64647cde5dc6a` |
| Windows ARM64 | `mihomo-windows-arm64-v1.19.35.zip` | `1c97ca17a867bad9a5052cb3a3e2773c7ae6da814acb662c6047549ed7c243d2` |

macOS / Linux / Android / iOS entries in `cores.lock.json` intentionally keep an
empty `sha256` until their digests are verified from the same official release —
`scripts/fetch-core.ps1` fails closed (exit 2) for those.

How Aether Clash uses mihomo:

- **Desktop (Windows / macOS / Linux)**: separate `mihomo` executable started as a
  child process ("sidecar") and driven through its documented local HTTP/WebSocket
  controller (`external-controller`, loopback only). The mihomo binary is not
  committed here; it is downloaded from the official release matching
  `cores.lock.json` and verified by SHA-256 before extraction.
- **Android**: linked in-process as `libmihomo.so` (GPLv3 combination work).
- **iOS**: linked in-process as `Mihomo.xcframework` inside the Network Extension.

GPLv3 obligations for distributing binaries (see `docs/architecture-proposal.md`
§五 for the full analysis):

1. Provide the Corresponding Source of mihomo (this repository + the exact upstream
   source tag above is sufficient for an unmodified mihomo) together with the
   license text and this notice.
2. If mihomo was modified, publish those modifications under GPL-3.0.
3. Do not add restrictions beyond GPLv3 (no locked bootloaders/kernel controls; any
   integrity check must be user-overridable).
4. Because the mobile builds link mihomo in-process, the whole application is
   distributed under the GPLv3 as well.

## 2. Wintun (Windows TUN driver) — not bundled yet

| Field | Value |
| --- | --- |
| Upstream | https://www.wintun.net/ |
| Source | https://git.zx2c4.com/wintun/ |
| License | Source: GPL-2.0; **official signed prebuilt `wintun.dll`: separate prebuilt-binary license shipped in the zip** |

Planned usage (milestone M1.3): use the **official signed** `wintun.dll`. Its prebuilt
license permits redistribution together with the application; the license text must be
reproduced in the release bundle. Never ship a self-compiled `wintun.dll` (that would
be GPL-2.0-only, which is incompatible with GPLv3).

## 3. sing-box (SagerNet/sing-box) — future optional adapter, not bundled

| Field | Value |
| --- | --- |
| Upstream | https://github.com/SagerNet/sing-box |
| License | GPL-3.0-or-later, with an additional **name use restriction** |
| Note | Only relevant if `SingBoxAdapter` is added (Phase 4). Do not use the "sing-box" name for promotion. |

## 4. Xray-core (XTLS/Xray-core) — not bundled

| Field | Value |
| --- | --- |
| Upstream | https://github.com/XTLS/Xray-core |
| License | MPL-2.0 (file-level copyleft; §3.2 source availability notice applies whenever an executable form is distributed, modified or not) |

## 5. Rule data / geo databases (future, not bundled yet)

When default rule templates or geo data ship (Phase 1.2+), record for each dataset:
source URL, version/date, license, and SHA-256. They must be listed here before release.

## 6. Build-time only tools (not redistributed)

Rust toolchain, Tauri, Svelte, Vite, Node.js, pnpm are used at build time only and are
not part of the distributed application. Their licenses apply to their own artifacts.
