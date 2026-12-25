# Third-Party Notices — Aether Clash

Aether Clash is licensed under **GPL-3.0-only** (see `LICENSE`). This file lists the
third-party components that are bundled, linked, or fetched by release tooling,
together with their licenses, copyright holders and source locations.

> Desktop release bundles include the pinned mihomo kernel, the five Geo databases
> listed in section 5, and (for NSIS setup packages) Microsoft's WebView2 Evergreen
> Standalone Installer. No third-party binary or Geo database is committed to git.
> They are fetched and verified fail-closed by `scripts/fetch-core.ps1`
> (`cores.lock.json` + `scripts/release-resources.lock.json`) and
> `scripts/fetch-geo.ps1` (`scripts/release-resources.lock.json`), and by
> `scripts/prepare-webview.ps1` (Authenticode signature verification).

## 1. mihomo (MetaCubeX/mihomo) — proxy kernel (bundled on desktop)

| Field | Value |
| --- | --- |
| Project | mihomo (formerly Clash.Meta) |
| Pinned version | **v1.19.35** (see `cores.lock.json` and `scripts/release-resources.lock.json`) |
| Upstream | https://github.com/MetaCubeX/mihomo |
| Source for the pinned version | https://github.com/MetaCubeX/mihomo/tree/v1.19.35 |
| License | **GPL-3.0** (verbatim GPLv3 text — 35,149 bytes, SHA-256 `3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986` — is appended to this repository's `LICENSE` after a short project header; LF-normalized SHA-256 matches `v1.19.35/LICENSE`) |
| Copyright | Copyright (C) mihomo / Clash.Meta contributors, and the original Clash authors (Dreamacro et al.) |

Pinned official releases (archive SHA-256 verified before extraction):

| Platform | Official asset | Archive SHA-256 |
| --- | --- | --- |
| Windows x64 (compatible build, bundled) | `mihomo-windows-amd64-compatible-v1.19.35.zip` | `ef7dd4dfd66a3c0f89325b6a69a946ca0962f5419c2e35df70d64647cde5dc6a` |
| Windows ARM64 | `mihomo-windows-arm64-v1.19.35.zip` | `1c97ca17a867bad9a5052cb3a3e2773c7ae6da814acb662c6047549ed7c243d2` |

Unpacked Windows x64 binary pin (`scripts/release-resources.lock.json`):

- File: `data/cores/v1.19.35/mihomo.exe` (61,241,856 bytes)
- Binary SHA-256: `c9fd94ddd922bbf0151d046f3b3db4f4be02da9f8bfc32cf288acde0cd507f27`
- Upstream zip member name: `mihomo-windows-amd64-compatible.exe`
- Self-reported version: `Mihomo Meta v1.19.35 windows amd64 with go1.26.12`

macOS / Linux / Android / iOS entries in `cores.lock.json` keep empty `asset` /
`sha256` fields until their digests are verified — `scripts/fetch-core.ps1` fails
closed (exit 2) for those.

Upstream name-use condition noted in MetaCubeX/mihomo `README.md`: downstream
projects not affiliated with MetaCubeX shall not contain the word `mihomo` in
their project names. Aether Clash is not affiliated with MetaCubeX and does not
use the word `mihomo` in its application or project name (it is mentioned only as
attribution to the unmodified bundled kernel).

How Aether Clash uses mihomo:

- **Desktop (Windows / macOS / Linux)**: unmodified `mihomo` executable run as a
  separate child process ("sidecar" / TUN helper child) and driven through its
  documented local HTTP/WebSocket controller (`external-controller`, loopback only).
- **Android**: linked in-process as `libmihomo.so` (GPLv3 combination work; not part
  of the Windows release).
- **iOS**: linked in-process as `Mihomo.xcframework` inside the Network Extension
  (not part of the Windows release).

GPLv3 obligations and Corresponding Source delivery for the mihomo binary:

1. **mihomo kernel Corresponding Source**: the bundled binary is the unmodified
   official release asset `mihomo-windows-amd64-compatible-v1.19.35.zip` from
   https://github.com/MetaCubeX/mihomo/releases/tag/v1.19.35 . Corresponding Source
   for that exact upstream build is the source of `MetaCubeX/mihomo` at tag
   `v1.19.35` (commit `af0c8cd6fe314e01cad8bb6bfbe3df717262a1a0`):
   https://github.com/MetaCubeX/mihomo/tree/v1.19.35
   (https://github.com/MetaCubeX/mihomo/archive/refs/tags/v1.19.35.zip ; upstream
   build recipe: `.github/workflows/build.yml` at that tag). Its Go module
   dependencies (including `github.com/metacubex/sing-tun v0.4.30`) are specified
   in `go.mod` / `go.sum` (the official binary's embedded Go build info records
   the main module version as `v0.0.0-20261211163500-af0c8cd6fe31+dirty`, whose
   pseudo-version base `af0c8cd6fe31` matches commit
   `af0c8cd6fe314e01cad8bb6bfbe3df717262a1a0` behind tag `v1.19.35`), and the Go
   toolchain version recorded in the binary is `go1.26.12`. Aether Clash does not
   modify mihomo's source or binary; any future modification to mihomo itself
   would be provided under GPL-3.0 together with the release.
2. **Aether Clash application source corresponding to a distributed build**:
   Aether Clash is distributed as a separate application that runs `mihomo.exe`
   as an unmodified child process (see "How Aether Clash uses mihomo" above).
   Source corresponding to a given Aether Clash build is the exact source tree
   from which that build was produced (the repository's `Cargo.toml` /
   `Cargo.lock`, `crates/`, `apps/`, build scripts in `scripts/`, and lock files
   `cores.lock.json` and `scripts/release-resources.lock.json`). Local or test
   packages built from an uncommitted or unpublished working tree are **not**
   represented as already published on GitHub. For public distribution where
   GPLv3 Corresponding Source delivery applies, the exact source tree
   corresponding to each distributed build (including any local changes built
   into it) must be delivered under GPL-3.0 together with that release (for
   example as a matching source archive attached to the release or at an
   identified public source URL accompanying that release), rather than merely
   asserting in advance that current sources are already published at
   `https://github.com/yihao0416-spec/aether-clash`.
3. **License text**: the verbatim GPLv3 license text ships alongside the binary
   in `LICENSE` (preceded by a short Aether Clash GPL-3.0 project header; the GPLv3
   body is byte-identical to mihomo v1.19.35 `LICENSE` after LF normalization).

## 2. Wintun (Windows TUN driver / API library) — embedded in the bundled Windows mihomo kernel

| Field | Value |
| --- | --- |
| Component | Wintun — `wintun.dll` (`FileDescription`: `Wintun API Library`, `ProductName`: `Wintun Driver`) |
| Pinned Wintun version | **0.14.1** (`FileVersion` / `ProductVersion` `0.14.1.0`), embedded unmodified in mihomo **v1.19.35** via `github.com/metacubex/sing-tun` **v0.4.30** |
| Upstream | https://www.wintun.net/ (official release package: https://www.wintun.net/builds/wintun-0.14.1.zip) |
| Source | https://git.zx2c4.com/wintun/ (GPL-2.0 source; not used to compile or replace the prebuilt DLL here) |
| Copyright | Copyright © 2018-2021 WireGuard LLC. All Rights Reserved. (verbatim from PE version resource `LegalCopyright` and `wintun/README.md`) |
| License | Official prebuilt `wintun.dll` is governed by WireGuard LLC's **Prebuilt Binaries License** (`wintun/LICENSE.txt` in `wintun-0.14.1.zip`, reproduced verbatim below — **not** GPL-2.0). Source code of Wintun is GPL-2.0; `wintun.h` in the same package carries `SPDX-License-Identifier: GPL-2.0 OR MIT`. |

Aether Clash does **not** place a standalone `wintun.dll` file in its portable zip
or NSIS installation directory, and users do **not** need to download or install
Wintun separately. However, it is **not** accurate to say Wintun is absent from
the Windows release: the official pinned mihomo Windows binaries themselves
contain an embedded, unmodified copy of the official signed Wintun 0.14.1 DLL.
Aether Clash redistributes that official mihomo binary unchanged, so this
embedded copy is distributed as part of the Windows release.

Verified facts for the pinned binaries:

- **Bundled Windows x64 kernel** (`mihomo-windows-amd64-compatible-v1.19.35.zip`,
  member `mihomo-windows-amd64-compatible.exe`, SHA-256
  `c9fd94ddd922bbf0151d046f3b3db4f4be02da9f8bfc32cf288acde0cd507f27`):
  - Go build info embedded in `mihomo.exe` records the dependency
    `github.com/metacubex/sing-tun` **v0.4.30** (`h1:I2uduvwspsREhnEJ3PAOZKE/tIYgwy2TN/ipPWTBjNA=`),
    matching `go.mod` line `github.com/metacubex/sing-tun v0.4.30` at mihomo tag
    `v1.19.35` (commit `af0c8cd6fe314e01cad8bb6bfbe3df717262a1a0`):
    https://github.com/MetaCubeX/mihomo/blob/v1.19.35/go.mod
  - `sing-tun` v0.4.30 embeds `amd64/wintun.dll` via `//go:embed` in
    `internal/wintun/dll_windows_amd64.go` and records `DLL version: 0.14.1` in
    `internal/wintun/README.md`:
    https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/internal/wintun/dll_windows_amd64.go
    and https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/internal/wintun/README.md
  - Byte-for-byte comparison (static file read only; the DLL was never executed,
    loaded, installed, or used to install a driver): the exact 427,552-byte
    `wintun.dll` from `wintun/bin/amd64/wintun.dll` in official
    `https://www.wintun.net/builds/wintun-0.14.1.zip` occurs once verbatim inside
    `mihomo.exe` at file offset `52983936` (`0x3287880`, inside outer PE section
    `.data`), spanning bytes `52983936..53411487` inclusive. Its SHA-256 is
    `e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce`.
    The same 427,552 bytes are byte-identical to
    `internal/wintun/amd64/wintun.dll` in `MetaCubeX/sing-tun` tag `v0.4.30`.
  - The embedded `wintun.dll` is a PE32+ (`Machine` `0x8664`, `OptMagic` `0x020B`)
    image with valid WireGuard LLC Authenticode signature (`CN=WireGuard LLC, ...`,
    `Get-AuthenticodeSignature` status `Valid` on the extracted byte slice) and
    exports the 14 `Wintun*` functions listed below, including
    `WintunCreateAdapter` and `WintunStartSession`. `mihomo.exe` itself is not
    Authenticode-signed.
  - Official `wintun-0.14.1.zip` SHA-256 (computed locally from the file
    downloaded from `https://www.wintun.net/builds/wintun-0.14.1.zip`): 750,540 bytes,
    `07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51`. No
    upstream SHA-256 sidecar was found at
    `https://www.wintun.net/builds/wintun-0.14.1.zip.sha256` (HTTP 404 when checked),
    so this zip digest is recorded as our own local measurement, not an
    upstream-published checksum.
- **Windows ARM64 kernel** (`mihomo-windows-arm64-v1.19.35.zip`, listed in
  section 1, archive SHA-256
  `1c97ca17a867bad9a5052cb3a3e2773c7ae6da814acb662c6047549ed7c243d2`):
  member `mihomo-windows-arm64.exe` (55,825,920 bytes, SHA-256
  `3e673a3fe151bc27648a04a48067512fc51cf2995703869d4d0ce4045b9a4d16`) likewise
  contains the exact 222,488-byte `wintun/bin/arm64/wintun.dll` from official
  `wintun-0.14.1.zip` (SHA-256
  `f7ba89005544be9d85231a9e0d5f23b2d15b3311667e2dad0debd344918a3f80`,
  byte-identical to `internal/wintun/arm64/wintun.dll` in `sing-tun` v0.4.30)
  once verbatim at offset `48352608` (`0x2E1CD60`). Aether Clash's pinned
  `scripts/release-resources.lock.json` `core` entry currently packages only
  `windows-x86_64`; the ARM64 archive pin in `cores.lock.json` is recorded in
  section 1.
- **How it is used at runtime**:
  - In `sing-tun` v0.4.30 `internal/wintun/dll_windows.go` and
    `internal/wintun/memmod/memmod_windows.go`, `sing-tun` passes `dllContent`
    (the embedded `wintun.dll` byte slice) to its in-process `memmod.LoadLibrary`
    loader rather than opening a side-by-side `wintun.dll` file from disk, and
    resolves exports by name with `memmod.Module.ProcAddressByName`.
  - Call chain in upstream source at the pinned tags: when mihomo's TUN
    listener is started (`listener/inbound/tun.go` -> `listener/sing_tun`
    `New`), `listener/sing_tun/server.go` calls `tunNew(tunOptions)` before
    creating the IP stack (`tun.NewStack`); on Windows,
    `listener/sing_tun/server_windows.go` `tunNew` calls `tun.New(options)`
    (`tun "github.com/metacubex/sing-tun"`), and `sing-tun` `tun_windows.go`
    `New()` calls `wintun.CreateAdapter` / `wintun.OpenAdapter` and
    `adapter.StartSession` regardless of the selected IP stack. This path runs
    only when the TUN listener is enabled; users do not download or install
    `wintun.dll` themselves (the driver component used by Windows when TUN is
    activated comes from the Wintun DLL already carried by the kernel).

### 2.1 Export and "Permitted API" check (`wintun.h`)

In `wintun-0.14.1.zip`, `wintun/include/wintun.h` (10,362 bytes, SHA-256
`510a5984fbf73efd21a61ada60edfe05e1a38a77c8c47f6d62e0ab1cdbdd460f`; line 1
`SPDX-License-Identifier: GPL-2.0 OR MIT`) defines function-type typedefs named
`WINTUN_<NAME>_FUNC` for the public Wintun API. Prebuilt `LICENSE.txt` §3(b)
defines the "Permitted API" as "only the API interfaces of the `wintun.h` file
distributed alongside the Software", and §3(d) grants the exception allowing
distribution alongside other software that uses the Software "only via the
Permitted API".

- The embedded `wintun.dll` exports exactly these 14 named functions (ordinals
  1–14), each matching a `WINTUN_*_FUNC` typedef in that `wintun.h`:

  | Ordinal | Export | `wintun.h` typedef | Resolved by `sing-tun` v0.4.30 (`NewProc` / `ProcAddressByName`)? |
  | --- | --- | --- | --- |
  | 1 | `WintunAllocateSendPacket` | `WINTUN_ALLOCATE_SEND_PACKET_FUNC` | Yes |
  | 2 | `WintunCloseAdapter` | `WINTUN_CLOSE_ADAPTER_FUNC` | Yes |
  | 3 | `WintunCreateAdapter` | `WINTUN_CREATE_ADAPTER_FUNC` | Yes |
  | 4 | `WintunDeleteDriver` | `WINTUN_DELETE_DRIVER_FUNC` | Yes |
  | 5 | `WintunEndSession` | `WINTUN_END_SESSION_FUNC` | Yes |
  | 6 | `WintunGetAdapterLUID` | `WINTUN_GET_ADAPTER_LUID_FUNC` | Yes |
  | 7 | `WintunGetReadWaitEvent` | `WINTUN_GET_READ_WAIT_EVENT_FUNC` | Yes |
  | 8 | `WintunGetRunningDriverVersion` | `WINTUN_GET_RUNNING_DRIVER_VERSION_FUNC` | Yes |
  | 9 | `WintunOpenAdapter` | `WINTUN_OPEN_ADAPTER_FUNC` | Yes |
  | 10 | `WintunReceivePacket` | `WINTUN_RECEIVE_PACKET_FUNC` | Yes |
  | 11 | `WintunReleaseReceivePacket` | `WINTUN_RELEASE_RECEIVE_PACKET_FUNC` | Yes |
  | 12 | `WintunSendPacket` | `WINTUN_SEND_PACKET_FUNC` | Yes |
  | 13 | `WintunSetLogger` | `WINTUN_SET_LOGGER_FUNC` | No (not looked up by `sing-tun`; exported by the DLL) |
  | 14 | `WintunStartSession` | `WINTUN_START_SESSION_FUNC` | Yes |

- Across all `.go` files in `sing-tun` tag `v0.4.30`, the `internal/wintun`
  package calls `NewProc("Wintun...")` for 13 of these exports (looked up through
  `memmod.Module.ProcAddressByName`); every one of the 13 is listed in `wintun.h`
  above. No non-`wintun.h` export of `wintun.dll` is referenced by
  `internal/wintun` (`ProcAddressByName` is called only from `lazyProc.Find` with
  the `NewProc` name).
- Note on §3(a) ("extract from"): the binary bytes are embedded unmodified inside
  upstream's `mihomo.exe` by upstream's dependency (`sing-tun` `//go:embed`), not
  extracted or modified by Aether Clash. Aether Clash does not separately extract,
  patch, re-sign, or ship a modified `wintun.dll`. Whether any particular reading
  of §3(a) or §3(d) applies to upstream's in-memory embedding is not a legal
  conclusion asserted here; users and redistributors can inspect the verbatim
  terms below and upstream sources linked above.

### 2.2 Verbatim Prebuilt Binaries License

Source: `wintun/LICENSE.txt` inside official
`https://www.wintun.net/builds/wintun-0.14.1.zip` (5,431 bytes with CRLF line
endings, SHA-256
`183adac21e7d96c508c8fd34d394b7b6708bc81564ad1bad61ab66143a008cd2`; 5,347 bytes
with LF line endings, SHA-256
`9aaf948856ce8845a762121306039ef09d0eeb4d9e4f4c355647d4081e818087`). Text
content below is verbatim (line endings normalized to LF):

```text
Prebuilt Binaries License
-------------------------

1. DEFINITIONS. "Software" means the precise contents of the "wintun.dll"
   files that are included in the .zip file that contains this document as
   downloaded from wintun.net/builds.

2. LICENSE GRANT. WireGuard LLC grants to you a non-exclusive and
   non-transferable right to use Software for lawful purposes under certain
   obligations and limited rights as set forth in this agreement.

3. RESTRICTIONS. Software is owned and copyrighted by WireGuard LLC. It is
   licensed, not sold. Title to Software and all associated intellectual
   property rights are retained by WireGuard. You must not:
   a. reverse engineer, decompile, disassemble, extract from, or otherwise
      modify the Software;
   b. modify or create derivative work based upon Software in whole or in
      parts, except insofar as only the API interfaces of the "wintun.h" file
      distributed alongside the Software (the "Permitted API") are used;
   c. remove any proprietary notices, labels, or copyrights from the Software;
   d. resell, redistribute, lease, rent, transfer, sublicense, or otherwise
      transfer rights of the Software without the prior written consent of
      WireGuard LLC, except insofar as the Software is distributed alongside
      other software that uses the Software only via the Permitted API;
   e. use the name of WireGuard LLC, the WireGuard project, the Wintun
      project, or the names of its contributors to endorse or promote products
      derived from the Software without specific prior written consent.

4. LIMITED WARRANTY. THE SOFTWARE IS PROVIDED "AS IS" AND WITHOUT WARRANTY OF
   ANY KIND. WIREGUARD LLC HEREBY EXCLUDES AND DISCLAIMS ALL IMPLIED OR
   STATUTORY WARRANTIES, INCLUDING ANY WARRANTIES OF MERCHANTABILITY, FITNESS
   FOR A PARTICULAR PURPOSE, QUALITY, NON-INFRINGEMENT, TITLE, RESULTS,
   EFFORTS, OR QUIET ENJOYMENT. THERE IS NO WARRANTY THAT THE PRODUCT WILL BE
   ERROR-FREE OR WILL FUNCTION WITHOUT INTERRUPTION. YOU ASSUME THE ENTIRE
   RISK FOR THE RESULTS OBTAINED USING THE PRODUCT. TO THE EXTENT THAT
   WIREGUARD LLC MAY NOT DISCLAIM ANY WARRANTY AS A MATTER OF APPLICABLE LAW,
   THE SCOPE AND DURATION OF SUCH WARRANTY WILL BE THE MINIMUM PERMITTED UNDER
   SUCH LAW. ALL EXPRESS OR IMPLIED CONDITIONS, REPRESENTATIONS AND
   WARRANTIES, INCLUDING ANY IMPLIED WARRANTY OF MERCHANTABILITY, FITNESS FOR
   A PARTICULAR PURPOSE OR NON-INFRINGEMENT ARE DISCLAIMED, EXCEPT TO THE
   EXTENT THAT THESE DISCLAIMERS ARE HELD TO BE LEGALLY INVALID.

5. LIMITATION OF LIABILITY. To the extent not prohibited by law, in no event
   WireGuard LLC or any third-party-developer will be liable for any lost
   revenue, profit or data or for special, indirect, consequential, incidental
   or punitive damages, however caused regardless of the theory of liability,
   arising out of or related to the use of or inability to use Software, even
   if WireGuard LLC has been advised of the possibility of such damages.
   Solely you are responsible for determining the appropriateness of using
   Software and accept full responsibility for all risks associated with its
   exercise of rights under this agreement, including but not limited to the
   risks and costs of program errors, compliance with applicable laws, damage
   to or loss of data, programs or equipment, and unavailability or
   interruption of operations. The foregoing limitations will apply even if
   the above stated warranty fails of its essential purpose. You acknowledge,
   that it is in the nature of software that software is complex and not
   completely free of errors. In no event shall WireGuard LLC or any
   third-party-developer be liable to you under any theory for any damages
   suffered by you or any user of Software or for any special, incidental,
   indirect, consequential or similar damages (including without limitation
   damages for loss of business profits, business interruption, loss of
   business information or any other pecuniary loss) arising out of the use or
   inability to use Software, even if WireGuard LLC has been advised of the
   possibility of such damages and regardless of the legal or quitable theory
   (contract, tort, or otherwise) upon which the claim is based.

6. TERMINATION. This agreement is affected until terminated. You may
   terminate this agreement at any time. This agreement will terminate
   immediately without notice from WireGuard LLC if you fail to comply with
   the terms and conditions of this agreement. Upon termination, you must
   delete Software and all copies of Software and cease all forms of
   distribution of Software.

7. SEVERABILITY. If any provision of this agreement is held to be
   unenforceable, this agreement will remain in effect with the provision
   omitted, unless omission would frustrate the intent of the parties, in
   which case this agreement will immediately terminate.

8. RESERVATION OF RIGHTS. All rights not expressly granted in this agreement
   are reserved by WireGuard LLC. For example, WireGuard LLC reserves the
   right at any time to cease development of Software, to alter distribution
   details, features, specifications, capabilities, functions, licensing
   terms, release dates, APIs, ABIs, general availability, or other
   characteristics of the Software.
```

Upstream pointers and related notices:

- Prebuilt binaries from `wintun.net` are distributed under this Prebuilt Binaries
  License rather than GPL-2.0, as stated in the `## License` section of
  `wintun/README.md` in the same zip and at https://www.wintun.net/.
- `wintun/README.md` also states: "**Do not distribute drivers or files named
  "Wintun", as they will most certainly clash with official deployments. Instead
  distribute [`wintun.dll` as downloaded from wintun.net](https://www.wintun.net).**"
  Aether Clash ships neither a standalone `wintun.dll` nor any driver file named
  `Wintun`; only unmodified upstream `mihomo.exe` is shipped.
- The Go wrapper code in `sing-tun` `internal/wintun` and
  `internal/wintun/memmod` that embeds and calls `wintun.dll` carries file headers
  `SPDX-License-Identifier: MIT` and `Copyright (C) 2017-2021 WireGuard LLC. All
  Rights Reserved.`
  (e.g. https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/internal/wintun/dll_windows.go).
  `sing-tun` as a whole is licensed under GPL-3.0-or-later
  (`Copyright (C) 2022 by nekohasekai <contact-sagernet@sekai.icu>`,
  https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/LICENSE). mihomo itself is
  licensed under GPL-3.0 and its verbatim GPLv3 license text is included in
  `LICENSE` (see section 1).

## 3. sing-box (SagerNet/sing-box) — not bundled

| Field | Value |
| --- | --- |
| Upstream | https://github.com/SagerNet/sing-box |
| License | GPL-3.0-or-later, with an additional name-use restriction |

Not bundled or linked in current releases.

## 4. Xray-core (XTLS/Xray-core) — not bundled

| Field | Value |
| --- | --- |
| Upstream | https://github.com/XTLS/Xray-core |
| License | MPL-2.0 |

Not bundled or linked in current releases.

## 5. Rule data / Geo databases (bundled in desktop releases)

Aether Clash Windows release packages bundle five Geo database files directly under
`data/` (`release-artifacts/AetherClash-win-x64/data/` and `publish/data/`), and
NSIS installs them into `<InstallDir>\data\`. They come from
**MetaCubeX/meta-rules-dat** (`release` branch artifacts), pinned to the immutable
commit **`0e965f09d1cf93ef249de5ac9e5ddc0668388409`** and verified by byte size,
SHA-256 and file format markers (never fetched from a moving `latest` tag at build
or install time):

- Repository: https://github.com/MetaCubeX/meta-rules-dat
- Pinned tree: https://github.com/MetaCubeX/meta-rules-dat/tree/0e965f09d1cf93ef249de5ac9e5ddc0668388409
- Build repository scripts/license: GPL-3.0 (`LICENSE` on the `master` branch).
  Per-file digests are published alongside files on the `release` branch as
  `<source>.sha256sum` and were cross-checked against the table below.

| Bundled filename (`data/...`) | Upstream file in meta-rules-dat | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `geoip.metadb` | `geoip.metadb` | 8,595,934 | `dcb23b25de6160f033c0cab357e9d611fca1fd635a174e5466e84463a0d536a1` |
| `geoip.dat` | `geoip.dat` | 16,857,557 | `ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc` |
| `geosite.dat` | `geosite.dat` | 4,395,398 | `d2102ff074f10e8ebdd5d53e34af7c75a72cb1226ae041427e129c43f49eae67` |
| `Country.mmdb` | `country.mmdb` | 7,663,924 | `fded1433834a974a398e7c8f2841246df152badbbb69264e4c14b24b98a63a66` |
| `ASN.mmdb` | `GeoLite2-ASN.mmdb` | 9,094,343 | `397f7c0549849a70463779c0710aa17c098ab705d98d0231f97e4cf4127a88c8` |

> **Maintainer compliance notice (MaxMind GeoLite2 / EULA §6 — must be read before redistributing):**
> GeoIP/ASN data (including `ASN.mmdb`, and the GeoLite2 Country data embedded in the
> Country/GeoIP files) is subject to the **MaxMind GeoLite End User License Agreement
> (EULA)** (https://www.maxmind.com/en/geolite/eula), which overrides pure CC BY-SA 4.0
> redistribution terms for MaxMind data (see 5.1 below).
> - **30-day version expiry:** Under EULA §6, recipients must stop using and destroy
>   a GeoLite2 database version **within 30 days after MaxMind releases a newer
>   version**. Because Aether Clash pins exact SHA-256 hashes in
>   `scripts/release-resources.lock.json` for reproducible builds, maintainers
>   **must refresh the pinned Geo commit/hashes on a regular schedule (well inside
>   MaxMind's 30-day release window)** and must not distribute releases bundling
>   stale GeoLite2 versions past that window. End users of a static offline build
>   likewise should update to a current release rather than run an outdated pinned
>   database indefinitely.
> - **Third-party disclosure / redistribution:** Under EULA §6 ("Disclosure of
>   Services"), except as permitted under the Creative Commons license referenced in
>   §3, disclosing the Services to third parties requires notifying MaxMind and
>   obtaining MaxMind's prior written consent, imposing the same or substantially
>   similar contractual obligations on recipients (including §§3 and 6 and the Data
>   Processing Addendum), and taking reasonable security measures. Public release
>   redistribution of `ASN.mmdb` should therefore be reviewed against MaxMind's
>   redistribution policy / EULA (https://www.maxmind.com/en/geolite/eula and
>   https://www.maxmind.com/en/geoip-data-redistribution) by the project maintainer.

### 5.1 Upstream provenance, modifications and licenses

Verified against `MetaCubeX/meta-rules-dat` `.github/workflows/run.yml`, upstream
`.sha256sum` files, and embedded MMDB metadata:

1. **GeoIP / Country data (`geoip.metadb`, `geoip.dat`, `Country.mmdb`)**
   - `meta-rules-dat` CI downloads `geoip.dat` and `Country.mmdb` directly from
     **Loyalsoldier/geoip** (`https://github.com/Loyalsoldier/geoip/raw/release/...`)
     (`country.mmdb` and `geoip.dat` hashes above are byte-identical to Loyalsoldier's
     published `.sha256sum` values) and converts `geoip.dat` to `geoip.metadb` with
     the mihomo/Meta `geo` converter (`geo convert ip -i v2ray -o meta`).
   - Loyalsoldier/geoip project license (https://github.com/Loyalsoldier/geoip#license)
     for its generated files: **CC-BY-SA-4.0 AND GPL-3.0**
     (https://creativecommons.org/licenses/by-sa/4.0/ and
     https://www.gnu.org/licenses/gpl-3.0.html). However, Loyalsoldier's files
     incorporate **MaxMind GeoLite2 Country** data, and MaxMind distributes GeoLite2
     Country under the **MaxMind GeoLite EULA** (with CC BY-SA 4.0 applying to
     copyrightable elements subject to the EULA per EULA §§1 and 3). To the extent
     any EULA restriction applies to the embedded GeoLite2 data, that restriction
     governs over a bare CC-BY-SA-4.0 interpretation (EULA §1).
   - Modifications made upstream by Loyalsoldier relative to raw MaxMind GeoLite2:
     China BGP-announced prefixes merged into `CN` (plus `CN-WITHOUT-BGP`), private/CN
     special ranges, and service categories (`cloudflare`, `cloudfront`, `facebook`,
     `fastly`, `google`, `netflix`, `telegram`, `twitter`, etc.) added.
   - Local modification by Aether Clash: **rename only, no byte change** — upstream
     `country.mmdb` is saved as `Country.mmdb` (capital `C`) to match the filename
     used by Aether Clash (`kernel.rs`); `geoip.dat` keeps its name; `geoip.metadb`
     is upstream's own converted file.
   - MaxMind copyright & license text embedded in upstream `GeoLite2-Country.tar.gz`
     (`COPYRIGHT.txt` and `LICENSE.txt`, verbatim):

     ```text
     Database and Contents Copyright (c) 2026 MaxMind, Inc.
     ```

     ```text
     Use of this MaxMind product is governed by MaxMind's GeoLite End User License Agreement, which can be viewed at https://www.maxmind.com/en/geolite/eula.

     This database incorporates GeoNames [https://www.geonames.org] geographical data, which is made available under the Creative Commons Attribution 4.0 License. To view a copy of this license, visit https://creativecommons.org/licenses/by/4.0/.
     ```

2. **ASN data (`ASN.mmdb`, upstream filename `GeoLite2-ASN.mmdb`) — MaxMind GeoLite2-ASN under the GeoLite EULA (not GPL-3.0 and not unrestricted CC BY-SA 4.0)**
   - **Actual license: MaxMind GeoLite End User License Agreement (GeoLite EULA)**
     (https://www.maxmind.com/en/geolite/eula) — **with CC BY-SA 4.0 for copyrightable
     elements only subject to that EULA (EULA §§1, 3), and CC BY 4.0 for incorporated
     GeoNames data. It is NOT GPL-3.0, and NOT unrestricted CC-BY-SA-4.0.**
   - Verified provenance (why this is the original MaxMind GeoLite2-ASN database):
     - `meta-rules-dat` CI downloads `GeoLite2-ASN.mmdb` verbatim via
       `wget https://raw.githubusercontent.com/xishang0128/geoip/release/GeoLite2-ASN.mmdb -O ./publish/GeoLite2-ASN.mmdb`
       (no rebuild or modification).
     - The `GeoLite2-ASN.mmdb` blobs on `xishang0128/geoip` and `Loyalsoldier/geoip`
       `release` branches are **byte-identical** (git blob
       `75b48e799ec7bb7e95d76b0946ebf8bcb63e8df6`, 9,094,343 bytes, SHA-256
       `397f7c0549849a70463779c0710aa17c098ab705d98d0231f97e4cf4127a88c8`), matching
       both projects' published `GeoLite2-ASN.mmdb.sha256sum` and the pinned
       `meta-rules-dat` commit hash. (Loyalsoldier's *modified* ASN dataset is a
       different file, `GeoLite2-ASN-Customized.mmdb`, and is NOT what is bundled.)
     - Embedded MMDB metadata inside the pinned file: `database_type = "GeoLite2-ASN"`,
       `description = "GeoLite2 ASN database"`, `languages`/`binary_format` per
       MaxMind's official mmdb format — confirming it is the **original MaxMind
       GeoLite2-ASN** database, merely mirrored via the GitHub release branches above.
     - Verbatim `COPYRIGHT.txt` and `LICENSE.txt` from MaxMind's own
       `GeoLite2-ASN.tar.gz` archive:

     ```text
     Database and Contents Copyright (c) 2026 MaxMind, Inc.
     ```

     ```text
     Use of this MaxMind product is governed by MaxMind's GeoLite End User License Agreement, which can be viewed at https://www.maxmind.com/en/geolite/eula.

     This database incorporates GeoNames [https://www.geonames.org] geographical data, which is made available under the Creative Commons Attribution 4.0 License. To view a copy of this license, visit https://creativecommons.org/licenses/by/4.0/.
     ```

   - **Redistribution and use restrictions imposed by the MaxMind GeoLite EULA**
     (summary for recipients — the binding text is at
     https://www.maxmind.com/en/geolite/eula):
     - **§1 (Priority over CC licenses / other terms):** The EULA governs over
       CC BY-SA 4.0, MaxMind's Data Processing Addendum, Privacy Policy and Website
       Terms (except as provided in §7). Where CC BY-SA 4.0 would otherwise permit
       unconditional sharing, the EULA's conditions still apply.
     - **§3 (Attribution, copyright notices & flow of license):** Copyrightable
       elements of the Services are licensed under CC BY-SA 4.0 *subject to this
       Agreement*. Recipients must provide attribution to MaxMind, must not remove,
       obscure or alter copyright notices or terms of use, and must make this
       Agreement (or a reference/URL to it) available to third parties receiving
       the Services.
     - **§6 — Disclosure of Services (third-party sharing / redistribution):**
       Except as permitted under the Creative Commons license referenced in §3,
       before disclosing the Services to any third party you must notify MaxMind and
       obtain **MaxMind's prior written consent**. Approved disclosures require
       binding third parties to **contractual obligations the same as or substantially
       similar to this Agreement** (including §§3 and 6 and the Data Processing
       Addendum). You are responsible for third parties' compliance.
     - **§6 — 30-day update and destruction duty:** You must cease using and destroy
       all copies of a version of the Services **within 30 days after MaxMind
       publicly releases a new version**. Upon expiration or termination of the
       EULA, you must immediately stop using and destroy all Services (MaxMind may
       require written certification of destruction).
     - **§6 — Security safeguards:** Maintain reasonable technical and organizational
       security measures to protect the Services, notify MaxMind of any data security
       incident, and cooperate in remediation.
     - **§4 — Prohibited FCRA / eligibility use:** You may not use the Services for
       purposes regulated by the Fair Credit Reporting Act (e.g., credit, insurance,
       employment, housing or license eligibility decisions).
     - **§5 — No personal / household / street-address identification:** You may not
       use the Services to identify a specific household, individual or street
       address.
     - **License termination:** Breach of the EULA (including the 30-day destruction
       or disclosure-consent terms) can terminate your rights to use the database.
   - Local modification by Aether Clash: **rename only, no byte change** —
     `GeoLite2-ASN.mmdb` is stored as `data/ASN.mmdb` so mihomo's `IP-ASN` lookup
     finds it under Aether Clash's expected filename. SHA-256 is unchanged.
   - **Incorporated GeoNames data (CC BY 4.0):** GeoLite2 incorporates GeoNames
     (https://www.geonames.org) geographical data made available under the
     **Creative Commons Attribution 4.0 International License**
     (https://creativecommons.org/licenses/by/4.0/;
     legal code: https://creativecommons.org/licenses/by/4.0/legalcode).
     Attribution: GeoNames (https://www.geonames.org), licensed under CC BY 4.0.

3. **GeoSite data (`geosite.dat`)**
   - Based on **v2fly/domain-list-community** (https://github.com/v2fly/domain-list-community),
     **MIT License**, `Copyright (c) 2018-2019 V2Ray` (full MIT license in 5.2 below),
     compiled by `meta-rules-dat` (`go run . -c ./configs/geosite.yaml -o ./geosite.dat`)
     with additions/merges from:
     - **felixonmars/dnsmasq-china-list** (https://github.com/felixonmars/dnsmasq-china-list) — GPL-3.0 (`cn`, `google-cn`, `apple-cn` lists).
     - **GFWList** (https://github.com/gfwlist/gfwlist) — LGPL-3.0 (via `cokebar/gfwlist2dnsmasq` for `gfw`).
     - **cokebar/gfwlist2dnsmasq** (https://github.com/cokebar/gfwlist2dnsmasq) — MIT (GFWList → dnsmasq conversion).
     - **crazy-max/WindowsSpyBlocker** (https://github.com/crazy-max/WindowsSpyBlocker) — MIT (`win-spy`, `win-update`, `win-extra` categories).
     - **xishang0128/rules** (https://github.com/xishang0128/rules) — see upstream repository terms (`biliintl`, `sharepoint` categories).
     - **XIU2/TrackersListCollection** (https://github.com/XIU2/TrackersListCollection) — MIT (`tracker` category merge with `v2fly:category-pt`).
   - `meta-rules-dat` build scripts and its compiled `geosite.dat` release artifact
     are published under the repository's **GPL-3.0** license; upstream component
     lists retain their respective copyright notices and licenses noted above.
   - Local modification by Aether Clash: **none** (byte-for-byte upstream `geosite.dat`).

### 5.2 Required attribution notices

**MaxMind GeoLite2 attribution (EULA §3 form and GeoLite2 form):**

> This product includes GeoLite Data created by MaxMind, available from https://www.maxmind.com.

> This product includes GeoLite2 data created by MaxMind, available from https://www.maxmind.com.

MaxMind license URL: https://www.maxmind.com/en/geolite/eula
Database copyright: Copyright (c) 2026 MaxMind, Inc. (and prior years for earlier
versions). Incorporated GeoNames data is (c) GeoNames contributors, CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/).

**Creative Commons Attribution-ShareAlike 4.0 International (CC-BY-SA-4.0):**

For the Loyalsoldier/geoip portions of `Country.mmdb`, `geoip.metadb` and `geoip.dat`
that are offered by Loyalsoldier under CC-BY-SA-4.0 (subject, for embedded MaxMind
GeoLite2 elements, to the MaxMind GeoLite EULA described above — see §1/§3 of the
EULA), you are free to share and adapt the material under CC-BY-SA-4.0: give
appropriate credit to **Loyalsoldier/geoip** and **MaxMind (GeoLite2)**, provide a
link to the license, indicate changes as documented in section 5.1 (upstream
augmentation and, for Aether Clash, filename renaming only), and distribute
adaptations of those CC-BY-SA-licensed portions under the same CC-BY-SA 4.0 license
(or a compatible later version) to the extent permitted by the EULA. Full license
deed and legal code: https://creativecommons.org/licenses/by-sa/4.0/ and
https://creativecommons.org/licenses/by-sa/4.0/legalcode

**Note on `ASN.mmdb` (`GeoLite2-ASN.mmdb`):** Do **not** rely on CC-BY-SA-4.0 alone
for `ASN.mmdb`. Although EULA §3 licenses copyrightable elements of GeoLite2 under
CC BY-SA 4.0, that license grant is expressly **subject to the MaxMind GeoLite EULA**
(EULA §§1 and 3), which adds redistribution-consent/flow-down, 30-day update &
destruction, security, non-FCRA and non-identification obligations summarized in
5.1(2). Full EULA: https://www.maxmind.com/en/geolite/eula

**GPL-3.0:**

The verbatim GPL-3.0 license text referenced for GPL-3.0-licensed portions is
included in this repository's `LICENSE` file (also shipped beside the binaries in
`release-artifacts/AetherClash-win-x64/LICENSE` and installed by NSIS), and is
available at https://www.gnu.org/licenses/gpl-3.0.txt

**LGPL-3.0 (GFWList component in `geosite.dat`):**

GFWList (https://github.com/gfwlist/gfwlist) is distributed under the GNU Lesser
General Public License v3.0: https://www.gnu.org/licenses/lgpl-3.0.txt

**v2fly/domain-list-community — MIT License (included verbatim as required):**

```text
MIT License

Copyright (c) 2018-2019 V2Ray

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## 6. Microsoft Edge WebView2 Evergreen Standalone Installer (bundled in NSIS setup only)

NSIS setup packages (`AetherClash-<version>-setup.exe`) include Microsoft's official
offline x64 WebView2 Evergreen Standalone Installer so the app can run on Windows
installations without the WebView2 Runtime. The portable zip does not include it.

| Field | Value |
| --- | --- |
| Component | Microsoft Edge WebView2 Runtime — Evergreen Standalone Installer (x64) |
| Upstream | https://developer.microsoft.com/microsoft-edge/webview2/ (official link `https://go.microsoft.com/fwlink/?linkid=2124701`) |
| License | Proprietary Microsoft software; redistributed unmodified as the official Microsoft installer under Microsoft's WebView2 redistribution terms |
| Copyright | Copyright (c) Microsoft Corporation. All rights reserved. |

The installer is downloaded only from Microsoft's official delivery CDN
(`*.dl.delivery.mp.microsoft.com` filestream path for
`MicrosoftEdgeWebView2RuntimeInstallerX64.exe`) and verified by byte size (offline
installer, not the online bootstrapper), PE header, Microsoft Corporation
Authenticode signature, and CompanyName metadata before packaging.

## 7. Build-time only tools (not redistributed)

Rust toolchain, Tauri, Svelte, Vite, Node.js, pnpm and NSIS are used at build time
only (NSIS bundles its standard stubs/plugins under its zlib/libpng-class license)
and their toolchains are not part of the redistributed application.
