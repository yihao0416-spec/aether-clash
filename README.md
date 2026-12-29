<div align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="96" height="96" alt="Aether Clash" />
  <h1>Aether Clash</h1>
  <p>轻量、克制的开源代理客户端，基于 <strong>Tauri 2 + Svelte 5 + Rust</strong>，以 <strong>mihomo</strong> 为内核。</p>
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
  <p><strong>简体中文</strong> · <a href="README.en.md">English</a></p>
  <p>
    <a href="#下载与安装">下载安装</a> ·
    <a href="#核心特性">核心特性</a> ·
    <a href="#从源码构建">从源码构建</a> ·
    <a href="#项目结构">项目结构</a> ·
    <a href="#开源许可与声明">许可与声明</a>
  </p>
</div>

## 简介

**Aether（以太）** 源自古希腊神话中纯净的上层大气，也是物理学中假想的透明传输介质。`Aether Clash` 旨在为开源代理内核 **mihomo** 提供一层足够薄、足够稳、开箱即用的现代化桌面客户端。

> **免责声明**：本仓库仅提供开源代理客户端工具，**不内置、不提供、不推广任何订阅链接或代理节点**。请仅在遵守当地法律法规的前提下使用。

## 核心特性

- **轻量常驻架构**：基于 Tauri 2 + Rust + Svelte 5（无重型 UI / 图表依赖），关闭主窗口时销毁 WebView，仅保留托盘常驻进程与代理内核；Windows 发行版采用 `+crt-static` 静态 CRT 编译，无需额外安装 VC++ 运行库。
- **系统代理与内置 TUN 双模式**：采用互斥状态机管理 `直连 / 系统代理 / 虚拟网卡（TUN）`；内置 `aether-service` 后台服务，首次开启 TUN 时按需单次提权安装并自动启动；异常退出与停止时按字段所有权精确还原系统代理。
- **订阅管理与本机迁移**：支持远程订阅链接、粘贴 Clash YAML / Base64 / 节点链接，以及手动扫描迁移本机其他 Clash 兼容客户端（FlClash、Clash Verge / Nyanpasu、Mihomo Party、Clash for Windows）的配置并自动回填源订阅链接、同步实时流量余额；内置不可变版本隔离、自定义 YAML 覆写、预校验与失败自动回滚。
- **Bento 仪表盘与桌面悬浮窗**：12 列可自由排序、缩放、显隐的卡片式仪表盘；提供「正圆液态水晶球」与紧凑「猫耳网速窗」两种悬浮窗形态（可展开快捷切换节点、测速并记忆桌面位置）；支持跟随系统 / 浅色 / 深色 / AMOLED 纯黑、10 套预设配色及边框 / 圆角 / 密度 / 字号 / 动效自定义。
- **流量统计与实时监控**：本地持久化记录本次会话 / 今日 / 近 7 天 / 历史累计流量，支持按节点、域名、规则排行；内置实时连接、系统连接与脱敏内核日志视图，支持自定义服务连通性检测并置顶至仪表盘。
- **应用 / 内核更新与隐私诊断**：支持应用内检查 GitHub Releases、校验 SHA-256 并重启更新（含中断回滚保护）；支持 mihomo 内核版本检测与热切换；支持一键导出经字段级脱敏与自检的诊断包。

## 下载与安装

前往 [GitHub Releases](https://github.com/yihao0416-spec/aether-clash/releases/latest) 获取最新版本。

### Windows x64 安装包说明

| 文件 | 类型 | 说明 |
| --- | --- | --- |
| `AetherClash-<version>-setup.exe` | NSIS 离线安装程序 | **推荐**。内置 mihomo 内核、5 份 Geo 数据库与离线 WebView2 运行时，开箱即用。 |
| `AetherClash-win-x64.zip` | 便携免安装压缩包 | 解压即可运行（含内核与 Geo 数据库），需系统已安装 WebView2 Runtime。 |

### 平台支持

| 平台 | 状态 |
| --- | --- |
| Windows x64 | 已发布可用 |
| macOS / Linux | 规划中（核心逻辑 `aether-core` 已跨平台解耦） |
| Android / iOS | 规划中 |

> **提示**：如遇异常中断导致系统代理残留，可在命令行运行 `AetherClash.exe --reset-proxy` 一键还原，或在「设置 → 诊断与排障」中手动复位。

## 从源码构建

### 环境要求

- **Rust**：`stable` 工具链（见 [rust-toolchain.toml](rust-toolchain.toml)）
- **Node.js & pnpm**：用于构建 Svelte 5 前端
- **MSVC Build Tools + Windows 10/11 SDK**：Windows 原生编译与链接
- **NSIS**：仅在制作 `setup.exe` 安装包时需要

### 常用命令（PowerShell）

```powershell
# 1. 安装前端依赖、类型检查、构建与单元测试
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop run check
pnpm --dir apps/desktop run build
pnpm --dir apps/desktop test

# 2. 运行 Rust 工作区测试（单线程避免固定端口争用）
cargo test --locked --workspace -- --test-threads=1

# 3. 本地构建静态 CRT 版本到 publish/（保留已有用户数据）
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-publish.ps1

# 4. 打包完整发行产物（ZIP / NSIS 安装包 / latest.json / SHA256SUMS.txt）
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-release.ps1 -Tag vX.Y.Z
```

> 发行版所需的 mihomo 内核与 Geo 数据库不直接提交至 Git，由 `scripts/fetch-core.ps1` 与 `scripts/fetch-geo.ps1` 依据 [cores.lock.json](cores.lock.json) 和 [scripts/release-resources.lock.json](scripts/release-resources.lock.json) 进行 SHA-256 校验后拉取。

## 项目结构

```text
aether-clash/
├─ Cargo.toml                  # Rust Workspace 配置
├─ cores.lock.json             # 代理内核版本与官方 SHA-256 锁定清单
├─ rust-toolchain.toml         # Rust 工具链配置
├─ LICENSE                     # GPL-3.0-only 许可证全文
├─ THIRD-PARTY-NOTICES.md      # 第三方组件与数据来源合规声明
├─ crates/
│  ├─ aether-core/             # 跨平台核心（订阅解析、版本存储、状态机、控制器、脱敏）
│  ├─ aether-sys/              # 平台桥接（WinHTTP、系统代理策略、自启、命名管道、FFI）
│  └─ aether-service/          # Windows TUN 提权后台服务（受保护 Named Pipe）
├─ apps/desktop/
│  ├─ src/                     # Svelte 5 + TypeScript 前端界面
│  └─ src-tauri/               # Tauri 2 宿主（托盘、窗口、IPC、内核与更新托管）
├─ scripts/                    # 构建、校验、资源拉取与 NSIS 打包脚本
└─ release-notes/              # 各版本发行说明
```

早期架构调研与设计归档：[docs/architecture-proposal.md](docs/architecture-proposal.md)

## 开源许可与声明

- 本项目基于 **[GPL-3.0-only](LICENSE)** 协议开源。
- 感谢以下优秀开源项目与社区数据：
  - [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)（代理内核，GPL-3.0）
  - [MetaCubeX/meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat)（Geo 数据库与规则来源）
  - [Tauri](https://tauri.app/) 与 [Svelte](https://svelte.dev/)
- 内核、Wintun、GeoIP/ASN（含 MaxMind GeoLite2 条款）及 WebView2 的完整署名与许可信息见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
