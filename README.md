# Aether Clash

> **极致轻量的全平台通用开源代理客户端** —— Windows · macOS · Linux · Android · iOS

**Aether（以太）** 源自古希腊神话中比空气更纯净的上层大气，也是物理学中假想的透明传输介质——取「穿透封锁、透明通行」之意。`Aether Clash` 以开源代理内核（mihomo）为引擎，做一层**足够薄、足够稳、面向普通用户开箱即用**的跨端外壳。

## 当前状态：Phase 1 · M1.1 ✅ / M1.2 + M1.3 后端 ✅（Pass A）/ M1.4 界面 ✅（Pass B，待实机编译打包）

Phase 0（方案评估）已通过评审并**由用户确认全部决策**：

| 决策项 | 结果 |
| --- | --- |
| 技术路线 | Tauri 2 + 极简前端 + 桌面端**关窗销毁 WebView**（托盘常驻只留 Rust 进程 + 内核） |
| 目标平台 | Windows / macOS / Linux / Android / iOS（Phase 1→4 递进：Win MVP → macOS/Linux → Android → iOS） |
| 内核与模式 | **mihomo**；系统代理 + TUN 双模式（互斥状态机） |
| 前端框架 | **Svelte 5**（Vite + TypeScript，零重型 UI 库） |
| iOS 分发 | 默认路径 ①：TestFlight（组织账号 + 过审）+ Ad Hoc（已注册设备）+ 源码自编译；**不承诺普通用户一键安装** |
| 项目名 | 显示名 **Aether Clash**，仓库/目录 **aether-clash**（原 `aether-proxy` 更名） |
| 许可与发布 | 公开发布 / 开源；整体 **GPL-3.0**（`LICENSE` 已通过 `scripts/fetch-license.ps1` 落地 GPLv3 全文） |
| 默认值 | 首选端口 `7890`（冲突自动换）、关窗销毁 WebView 托盘常驻、默认不开机自启 |

**工程里程碑（Phase 1）**：

| 里程碑 | 内容 | 状态 |
| --- | --- | --- |
| **M1.1** | 更名 `aether-clash` + Rust Workspace / Tauri 2 / Svelte 5 工程初始化 + `aether-core` 三不变量模块 + 关窗销毁 WebView 托盘壳 + 单元测试 | ✅ 已审查并打包（`publish/AetherClash.exe` 5.04 MB） |
| **M1.2** | 订阅下载 / 版本隔离覆写 + mihomo sidecar 托管 + staging 镜像预验证 + G1–G5 门禁与回滚 + External Controller 客户端 | ✅ 已落盘（Pass A） |
| **M1.3** | Windows 系统代理（分阶段快照 + 逐字段所有权恢复）+ Windows TUN 提权服务（`aether-service` + 受保护 Named Pipe）+ 开机自启 | ✅ 已落盘（Pass A） |
| **M1.4** | Svelte 5 通用开箱界面（订阅导入 / 节点切换 / 测速 / 双模式 / 实时监控 / 脱敏诊断）+ 轻量预算实测 | ✅ 已落盘（Pass B） |

📄 完整设计文档：[docs/architecture-proposal.md](docs/architecture-proposal.md)（v1.1，已确认 · Phase 0 结束）

## 仓库结构（M1.2 + M1.3 落盘）

```
aether-clash/
├─ Cargo.toml                  # Rust Workspace（aether-core / aether-sys / aether-service / desktop src-tauri）
├─ rust-toolchain.toml         # stable + rustfmt + clippy
├─ cores.lock.json             # 内核锁定清单（mihomo v1.19.35，Windows x64/ARM64 官方 SHA256 已填入）
├─ LICENSE                     # GPL-3.0-only（GPLv3 全文已落地）
├─ THIRD-PARTY-NOTICES.md      # mihomo / Wintun / sing-box / Xray 声明与义务
├─ scripts/
│  ├─ fetch-core.ps1           # 按 lock 下载桌面内核并校验 SHA256（fail-closed）
│  ├─ fetch-license.ps1        # 从固定来源下载 GPLv3 全文 → 校验 sha256 → 写入 LICENSE
│  └─ license.sha256           # 已固定：3972dc97…6986
├─ crates/
│  ├─ aether-core/             # 五端共享核心（#![forbid(unsafe_code)]）
│  │  └─ src/
│  │     ├─ profile/store.rs   # 不可变版本目录 + state.json{active,last_good,seq} + 备份/恢复 + seq 拒绝
│  │     ├─ profile/manager.rs # profiles.json 原子写 + Subscription-Userinfo / Content-Disposition 解析 + override
│  │     ├─ profile/fetch.rs   # 订阅拉取（HttpGetter 抽象）+ 响应头解析
│  │     ├─ profile/render.rs  # Clash YAML / Base64 / 节点列表识别 + 骨架 + 覆写深合并 + 运行期字段注入
│  │     ├─ profile/staging.rs # staging 镜像计划 + 派生配置 + 白名单结构化 diff
│  │     ├─ controller.rs      # mihomo external-controller 客户端（纯 std HTTP/1.1 + 最小 WebSocket）
│  │     ├─ state.rs           # 内核生命周期状态机 + 代理模式互斥状态机 + CoreStatus
│  │     ├─ redact.rs          # 结构化白名单脱敏 + 字段级自检 + URL 解析器 + 日志整行占位符 + 幂等
│  │     └─ hash.rs / error.rs / lib.rs
│  ├─ aether-sys/              # 平台桥接
│  │  └─ src/
│  │     ├─ proxy_policy.rs    # 纯逻辑：分阶段快照 + 逐字段所有权恢复判定（可单测）
│  │     ├─ windows.rs         # 注册表 + WinINet 系统代理；TUN Named Pipe 客户端
│  │     ├─ autostart.rs       # HKCU Run 开机自启
│  │     ├─ http_get.rs        # WinHTTP 订阅下载（无 TLS crate）
│  │     └─ win_ffi.rs         # 全部 unsafe FFI 集中处
│  └─ aether-service/          # aether-service.exe：Windows 服务（TUN 提权）+ 受 DACL 保护 Named Pipe
└─ apps/desktop/
   ├─ src/                     # Svelte 5 + TS 前端（M1.4）
   │  ├─ App.svelte            # 外壳：左侧导航 + 顶部状态栏 + Toast
   │  ├─ app.css               # 全局深色主题（零 UI 框架）
   │  ├─ lib/{ipc.ts, format.ts, store.svelte.ts}
   │  └─ views/{Dashboard, Proxies, Profiles, Logs, Settings}.svelte
   └─ src-tauri/src/
      ├─ lib.rs                # 托盘（含直连/系统代理/TUN 菜单）、关窗销毁 WebView、--reset-proxy CLI
      ├─ commands.rs           # 全量 IPC 命令（订阅/内核/模式/测速/连接/诊断/自启/TUN 服务）
      ├─ kernel.rs             # mihomo sidecar 托管 + G1–G5 门禁 + staging + 回滚 + 控制器封装
      ├─ workflow.rs           # 订阅 → 渲染 → 不可变版本 → 应用（单把提交锁）
      ├─ modes.rs              # Direct/SystemProxy/Tun 切换、启动恢复、退出清理
      ├─ tun_config.rs         # 生成 tun.enable=true 的运行配置
      └─ paths.rs              # 数据根与内核定位
```

## 如何构建与测试（需要 Rust 工具链 + pnpm）

```powershell
# 1) 前端构建（Tauri 的 frontendDist 需要 dist/ 存在）
pnpm --dir apps/desktop install
pnpm --dir apps/desktop build

# 2) 核心与桌面端单测
cargo test --workspace

# 3) 桌面宿主编译检查
cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml

# 4) TUN 提权服务（需管理员）
cargo build --release -p aether-service
.\target\release\aether-service.exe install --owner-sid <S-1-5-21-...>
```

> ⚠️ Pass A 代码为静态编写（本会话 `cargo`/`pnpm` 仍被权限网关拦截），**未执行编译与单测**；请在具备工具链的环境中运行 `cargo test --workspace` 与 `cargo check`，若有 Tauri 2 / Win32 细节需微调，转回修复。
> ⚠️ `aether-service.exe` 的 Named Pipe 默认只允许 SYSTEM + 安装时写入的 `--owner-sid`（`aether-service.owner` 侧车文件）；未指定时退化为 Administrators。
> ⚠️ 运行期目录（`runtime/<session>/`、`runtime/tun/`）含一次性 controller secret，已通过 `SetNamedSecurityInfoW` 限定为 SYSTEM + Administrators + 当前用户；controller secret 由 `BCryptGenRandom` 生成（64 hex）。

### Pass A 返工修订（v1.2 修订）

- **编译阻塞**：staging 的 `wait_version` 改 `self.wait_version(&mut proc)`；staging 根目录在镜像前无条件 `create_dir_all`（完整 Clash YAML 无本地文件也能跑 staging）。
- **订阅刷新不换端口**：运行中内核沿用既有 `mixed-port`（系统代理指向它）；仅内核未运行时才 `pick_mixed_port(7890)`。
- **TUN 服务安装**：`install_tun_service` 改为 UAC 提权（`ShellExecuteExW runas`）→ 传 `--owner-sid <当前用户SID>` → `sc start AetherClashTun` → 轮询 Named Pipe 确认；卸载同理并确认管道消失。
- **TUN 用活动订阅**：`tun_config` 按 `profiles.json` 的 active（或上次成功应用的 profile）取 `last_good`，不再「取第一个目录」；TUN 内核有自己的 controller 端口 + secret，注册到 kernel manager 后 `/proxies` 等命令在 TUN 模式仍可用。
- **回滚闭环**：`rollback_after_failure` 检查指针写入 → 重启旧内核 → 重跑 G3/G4；任一步失败 → `fail_hard`（停内核、清 `last_good`、`Failed`）并通过 `ApplyOutcome.rollback_failed` 让调用方按所有权还原系统代理。跨订阅切换失败恢复原 active profile。
- **统一停止清理**：`stop_kernel_and_converge`（手动停内核 / 删活动订阅 / 内核异常退出）统一：停采集 → 停内核 → 停 TUN → 按所有权还原系统代理 → 模式归 Direct；新增 `kernel_health_check` 供 UI 轮询异常退出。
- **WinHTTP 截断**：读取失败或超过 32 MiB 上限直接报错，绝不把截断的订阅提交为新版本。
- **采集器**：`CollectorHandle` 每内核会话一组线程，`attach` 幂等、`stop` 可停、断线退避重连；日志入缓冲前先 `redact_log_line`。
- **完整 YAML 缺策略组**：从真实 `proxies` 名生成 `⚡ 自动选择` + `🚀 节点选择`（含真实节点 + DIRECT），不再只有 DIRECT。

### Pass B（M1.4 界面 + 实机修复）

- 后端：`kernel.rs` `wait_version` 返回 `Ok(())`（原 `Ok(v.version)` 类型不匹配）；`controller.rs` chunked 测试第二个 chunk 改为 `3\r\n:1}\r\n`（原 `2\r\n:1` 少一个 `}`）；移除 `modes.rs` 未用导入与 `aether-service` 多余 `mut`；`export_diagnostic` 的 `logs` 接入 `obs::logs_snapshot(…, 100)` 并格式化为可解析的 `level=… msg="…"` 行（经脱敏自检）。
- 前端（`apps/desktop/src/`，零重型 UI/图表库，纯 CSS + 内联 SVG）：
  - `lib/ipc.ts` 全量强类型 IPC 封装（含 `snake_case → camelCase` 映射：`userAgent` / `timeoutMs` / `jsonText`）；`lib/format.ts` 格式化工具；`lib/store.svelte.ts` 共享状态与轮询（2 s 状态/流量、5 s 健康检查）。
  - `views/Dashboard.svelte`：直连/系统代理/TUN 一键切换、规则模式、内核启停、实时上下行 + 内联 SVG 趋势图、当前订阅与流量/到期、门禁报告、异常退出横幅、代理急救复位。
  - `views/Proxies.svelte`：策略组与节点卡片、点击切换节点、单节点/整组/全部测速（延迟分色）、关键词筛选。
  - `views/Profiles.svelte`：URL 一键导入、粘贴 YAML/Base64 导入、订阅列表（流量/到期/版本）、切换/刷新/重新应用/删除、内联 `override.yaml` 编辑、应用报告。
  - `views/Logs.svelte`：连接表（搜索/断开全部）+ 已脱敏内核日志（级别着色、暂停滚动）。
  - `views/Settings.svelte`：TUN 服务状态与安装/卸载（UAC）、开机自启、系统代理复位、导出并复制脱敏诊断包（脱敏统计 + 自检通过）、关于与 GPL-3.0 声明。
  - `package.json` 增加 `pnpm.onlyBuiltDependencies: ["esbuild"]`。

### Pass B 返工修订（v1.3）

- **活动订阅与内核一致**：`KernelManager` 新增 `running_profile` / `running_version` / `active_kernel()` / `running_target()`；「同内容跳过」仅在**运行中的 sidecar 正服务该 profile 且该 version** 时生效（切回历史订阅不再被跳过）；`write_and_apply` 成功后才 `profiles.set_active`；跨订阅切换失败时 `rollback_after_failure` 恢复**原运行订阅**的 `last_good`（含端口/控制器）。
- **关窗后仍能断网恢复**：新增 Rust 常驻健康监控线程 `spawn_health_monitor`（3 s，`App::try_state` 退出即停），不再依赖前端轮询；`KernelManager::begin_transition()`（`TransitionGuard`）让所有有意切换/重启期间跳过健康检查；TUN 模式用 `probe_controller()`（`GET /version`）判定存活。前端 `kernel_health_check` 改为**只读探针**，恢复只由 Rust 监控执行（避免双跑）。
- **统一内核会话**：`ActiveKernel { None, Sidecar, Tun }`；`activate_tun`/`deactivate_tun` 由 `KernelManager` 持有（TUN 钩子 `TunHooks` 注入）；TUN 下刷新订阅走 `via_tun` 分支（重启 helper 内核而非再起 sidecar），并在成功后**重新 attach 采集器**；TUN 激活后 G2+G3 复验；`stop_active()` 统一停两种内核。
- **复位与失败上报**：`reset_proxy` 还原后把 `SystemProxy` 模式同步为 `Direct`（再次点击同一模式不再空操作）；`stop_kernel_and_converge` 返回 `Result`，系统代理还原失败会传回 UI（`kernel_stop` / `remove_profile` 不再吞错）；`tun_config` 新增 `prepare_tun_config_for` / `prepare_tun_config_from_final`（按 final.yaml 生成）。

### 视觉重塑（v1.4：品牌图标 + Obsidian Prism 设计系统）

- **品牌资产接入**：托盘改为嵌入真实 32×32 RGBA 棱镜图标（`icons/tray-32x32.rgba`，`include_bytes!`）；`tauri.conf.json` 的 `bundle.icon` 补齐 4 个多分辨率图标；窗口默认 1080×720（最小 860×580）；侧栏与「关于」展示 `brand-icon.png`。
- **设计系统（`app.css`）**：深色 **Obsidian Prism**（画布 `#080C16` + 青靛微光、玻璃感半透明卡片、电光天青 `#38bdf8`、主按钮渐变 `#0ea5e9 → #6366f1`）与浅色 **Porcelain Mist**（`[data-theme="light"]`，`#F4F7FB` 画布 + 纯白卡片），主题持久化到 `localStorage`；统一 Segmented Control、Toggle Switch、状态呼吸灯、`tabular-nums`、键盘焦点环与自定义滚动条。
- **图标系统**：新增 `lib/Icon.svelte`（30+ 个 1.75px 线框 SVG 图标），替换全部 Unicode 符号。
- **壳层**：216px 侧栏（品牌 + 发光指示条导航 + **底部实时迷你状态卡**）、顶栏页面标题 + 状态胶囊 + 主题切换按钮；`store.tab` 统一管理跨页跳转（空态「去导入订阅」/「前往总览」）。
- **五视图重构**：Dashboard（Hero 模式主控 + 三段 Segmented + 渐变面积图 + 配额进度条 + 门禁药丸）；Proxies（可折叠策略组 + 高密度节点网格 + 选中发光描边/勾选 + 延迟圆点）；Profiles（分段导入区 + 双列卡片 + 覆写编辑器）；Logs（活跃连接 / 内核日志双子 Tab + 终端风日志面板）；Settings（分组设置卡 + Toggle Switch + TUN 状态卡 + 诊断自检徽章 + 关于）。

### 视觉复审修订（v1.5）

- **覆写编辑器竞态**：`openOverride` 改为单调 `overrideSeq` 令牌 + 订阅 ID 双重校验，迟到的 `readOverride` 响应不会写入当前编辑器；`closeOverride()` 统一收起并作废在途请求；**读取完成前禁用「保存并应用」**（`disabled={!!store.busy || overrideLoading}`），`saveOverride` 内再做一次守卫，避免把空/他人文本写进别的订阅。
- **浅色主题对比度**：`[data-theme='light']` 加深状态色 —— `--accent/--accent-2: #0369a1`、`--ok: #047857`、`--warn: #92400e`、`--bad: #be123c`、`--info: #1d4ed8`、`--muted: #5b6b80`、`--faint: #5f6e85`；主按钮渐变改为 `#0369a1 → #4f46e5`（白字 5.9:1 / 6.3:1）。在 `--panel-2 (#f1f5f9)` 上按 WCAG 相对亮度公式核算：ok 5.0:1、warn 6.5:1、bad 5.7:1、accent 5.4:1、muted 5.0:1、faint 4.7:1（均 ≥ WCAG AA 4.5:1）；深色主题 `--faint` 提亮为 `#74849b`（在 `--panel` 上约 4.8:1，`--muted` 6.8:1，层级仍可区分）。
- **总览报告同步与可访问性**：`Profiles.afterReport` 同步写 `store.lastReport`，导入 / 刷新 / 切换订阅 / 保存覆写 / 重新应用后「总览 → 最近一次应用结果」即时更新；删除订阅的纯图标按钮补 `aria-label` 与 `title`（含订阅名称）。

### 外观体系（v1.6：FlClash 风格哑光炭黑 Bento + 动态主题）

- **无边框窗口**：`tauri.conf.json` 与 `create_or_focus_main_window` 均为 `decorations: false`、默认 1120×740（最小 920×620）；`App.svelte` 自绘标题栏（`data-tauri-drag-region` 拖拽区 + 外观/深浅色切换 + 置顶 / 最小化 / 最大化 / 关闭），`capabilities/default.json` 仅补齐所需权限：`allow-start-dragging`、`allow-minimize`、`allow-toggle-maximize`、`allow-close`、`allow-set-always-on-top`、`allow-is-maximized`。关闭仍为「关闭到托盘」（`CloseRequested` 拦截 → 销毁 WebView，进程驻留托盘）。
- **动态主题引擎（`lib/theme.svelte.ts`，零依赖）**：输入 `mode`（跟随系统 / 浅色 / 深色）、`seed`（主题色十六进制）、`pureBlack`（AMOLED 纯黑）、`borderStyle`（无边框 / 微边框 / 描边 / 主题色）、`cardRadius`（利落 / 标准 / 圆润），全部持久化到 `localStorage`。引擎用 sRGB↔HSL + WCAG 相对亮度从 `seed` 推导整套色调令牌（`--primary` / `--on-primary` / `--primary-container` / `--primary-soft` / `--primary-ring` / `--accent-grad` / `--glow` / 开关轨道与滑块），确保选中胶囊始终「柔和底色 + 高对比墨色」；`auto` 跟随 `prefers-color-scheme` 变化。
- **设计系统（`app.css`）**：哑光炭黑 `#111215` 画布 + `#1D1E23` 卡片 + 薰衣草蓝 `#B4C5FF` 默认色调；`[data-theme]` / `[data-pure-black]` / `[data-border]` / `[data-radius]` 四个属性驱动整站换肤；提供 Material 3 圆角胶囊按钮（`.seg`）、M3 Switch、色调药丸（`.badge.*` / `.soft-*`）、焦点环、`tabular-nums` 与自定义滚动条。旧视图使用的 `--panel` / `--panel-2` / `--radius` / `--accent-soft` 等名称以别名方式映射到新令牌（自定义属性在取值时解析，换肤即时生效）。
- **外观面板**：标题栏调色板按钮 / 总览头部 / 设置页均可唤起（`store.appearanceOpen`）——主题模式三态、7 个预设主题色 + 取色器自定义、纯黑模式开关（仅深色可用）、卡片边框与圆角四/三档、一键恢复默认。
- **总览 Bento 网格 + 小组件编辑**：`DASH_CARDS`（运行状态 / 实时流量 / 上传 / 下载 / 出站模式 / 内存与运行时长 / 内网与端口 / 当前订阅 / 连通性测速 / 策略组快捷 / 最近一次应用结果）按 `store.dashOrder` 排列、`store.dashHidden` 隐藏，顺序与可见性持久化；编辑模式下每卡可上移 / 下移 / 隐藏，已隐藏卡片可从编辑栏恢复或一键恢复默认布局（FlClash 的小组件编辑模式）。
- **真实运行时指标**：新增 `runtime_metrics` 命令（`aether-sys::process_working_set_bytes` 调 `K32GetProcessMemoryInfo`；`local_lan_ipv4` 仅用 UDP `connect` 选路由，不发包），返回本应用 / 内核进程工作集、内核运行时长、混合端口与内网 IP，供「内存与运行时长」「内网与端口」卡片与连通性测速使用（无数据时显示 `—`，不编造数字）。

### 外观体系复审修订（v1.7）

- **外观面板遮挡预览**：遮罩仍是一个透明 `<button>`，全局 `button:hover` 会把它涂成实色。新增 `.frame > button.appearance-backdrop:hover:not(:disabled)`（同 `:active`）以更高特异性强制 `background/border-color/transform/filter` 复位，无需 `!important`；面板本体由 `<aside role="dialog">` 换成原生 `<dialog open>`（隐式 dialog 角色，消除 Svelte 的 `a11y_no_noninteractive_element_to_interactive_role` 构建警告），并重置 UA 默认边距 / 定位以保持弹出卡片外观。
- **卡片边框四档全覆盖**：配置页订阅卡片（`.profile`）与代理页节点卡片（`.node`）由固定 `1px solid var(--line)` 改为 `var(--border-width) solid var(--border-color)`；悬停改为加投影（不再改写边框色），选中态（`.profile.active` / `.node.selected`）保留主题色描边 + 光环，日志页表格容器与日志面板同步接入。
- **浅色主题对比度动态校正**：`theme.svelte.ts` 新增 `ensureContrast(h, s, baseL, ink, dir)` —— 墨色由设计固定（深色=深墨浅底、浅色=白墨深底），只沿 `dir` 步进 HSL 亮度直到 `contrast()` ≥ 4.5；`--primary` / `--primary-container` / `--accent-grad` 三处派生全部走该函数，`--accent` 用 `readableAccent()` 对最不利中性面（深 `#262830` / 浅 `#eef0f6`，即 `--card-2`）校验。薄荷翡翠、琥珀暖金在浅色下不再出现 3.6–3.7∶1 的白字按钮。
- **卡片排序与显示一致**：`store.moveDashCard` 改为在**可见列表**中定位相邻项、再按 `dashOrder` 原索引交换，隐藏卡占位不动（隐藏「实时流量」后「上移上传」即刻生效）；Bento 网格去掉 `grid-auto-flow: dense`，消除宽卡留下的空位被回填导致的「视觉顺序 ≠ 保存顺序」。
- **轮询合并 + 过期响应丢弃**：三个定时器（2 s 状态 / 5 s 健康 / 3 s 指标）合并为单一 `pollTick`（2500 ms，健康探测每 2 个 tick ≈ 5 s），tick 不重叠（`pollBusy`）；状态 / 流量 / 指标 / 代理四路各有请求序号，`await` 返回后序号不匹配或内核已不在运行即丢弃 —— 内核停止时清空的 `traffic` / `proxies` 不会被晚到的旧响应写回；`stopPolling` 递增全部序号作废在途请求。
- **指标轮询不再阻塞**：`runtime_metrics` 不再调用 `TunController::status`（其命名管道 `WaitNamedPipeW` 最坏阻塞 10 s），改为读取启动时缓存的 `KernelManager::tun_pid()`（`TunHooks.start` 现在回传 helper `START` 应答里的 PID）；`proxy_delay` / `group_delay` / `tun_status` / `tun_service_installed` 改为 `async` 命令，跑在 Tauri 工作线程池而不是主线程。
- **测速结果不错配**：结果改为 `{ node, ms }` 并只在 `node === speedTarget` 时展示，发起前先清空旧值，切节点后旧结果自动隐藏；`DELAY_TIMEOUT_MS = 5000` 由 Dashboard / Proxies 共用（与后端 `unwrap_or(5000)` 一致），后端 `delay_budget()` 给控制器客户端 `timeout_ms + 1.5 s` 传输余量，不再被 1.5 s 默认超时提前掐断。
- **测速颜色与不可用指标**：延迟分色改为内联 `color` 映射（组件作用域的 `.big-num` 规则会压过全局 `.delay-*`，内联样式不受此影响）；内核未运行或 `app_memory_bytes == 0` / `uptime_secs == 0` 时一律显示 `—`，不再出现 `0s` 或 `0 B`。

### 易用性与去 AI 味（v1.8）

- **启动自动拉起内核 + 恢复上次模式**：新增 `<data_root>/app_prefs.json`（`prefs.rs`，原子写）保存 `auto_start_kernel`（默认开）/ `restore_last_mode`（默认开）/ `last_mode`；`app_prefs_get` / `app_prefs_set` 为 IPC，设置页提供两个开关。`lib.rs::spawn_autostart` 在后台线程（首帧之后 600 ms，绝不阻塞开窗）检查「存在 active 且 `last_good` 校验通过的订阅」→ 调 `Workflow::ensure_running()` 走完整 staging 流水线启动内核并挂采集器 → 若 `restore_last_mode` 且上次为 `SystemProxy`/`Tun`，再 `modes::switch_mode` 恢复；恢复失败安全降级回 `Direct`。`modes::switch_mode` 成功后写入 `last_mode`，`stop_kernel_and_converge` / 复位收敛时写回 `Direct`（下次启动不会在无内核时恢复代理模式）。
- **内核版本检测 + 一键更新（mihomo Release）**：`paths::find_kernel` 与 `aether-service` 的 `find_kernel` 一并由字典序改为 **SemVer 数值比较**（修掉 `v1.19.9` 压过 `v1.19.35`）；`KernelManager::kernel_exe` 改为 `RwLock<PathBuf>`（`kernel_exe()` / `set_kernel_exe()`）以便热切路径。新增 `kernel_update.rs`：`version_info`（当前路径/版本 + `<data_root>/cores/*` 已装版本）、`check_update`（`WinHttpGet::get_raw_capped` 读 GitHub `releases/latest`，按平台选 `mihomo-windows-amd64-compatible-*.zip` / `arm64`）、`download_and_install`（校验 size + `assets[].digest` 的 SHA-256 → 自写最小 ZIP 中央目录读取器 + `flate2` raw DEFLATE 解出可执行文件——先找字面 `mihomo.exe`，否则接受归档里**唯一**的 `.exe`（官方包按资产名命名）→ 校验 `MZ` 头与体积 → 原子写入 `<data_root>/cores/<version>/mihomo.exe` + `manifest.json` → 跑 `mihomo -v` 确认可执行）。IPC：`kernel_version_info` / `kernel_check_update` / `kernel_update`（均为 `async`）；运行中的内核用 `reapply_override` 平滑切换，新内核启动失败则回退旧路径并恢复旧内核。旧版本目录保留可回退。
- **流量统计页**：新增 `traffic_stats.rs` 与 `<data_root>/traffic_stats.json`（60 s 节流 + 退出时强制原子落盘）：`TrafficStats::add_sample` 由 `obs::Rings::push_traffic` 喂入，累计**本次会话 / 今日（本地时区，`aether_sys::local_date_string`，跨午夜自动滚入历史）/ 近 7 天按日 / 历史累计**；`observe_connections` 每 5 s 采样 `/connections`，对每条连接的累计 `upload`/`download` 做**差分**后归因到末跳节点（`chains.last()`）、目标主机、命中规则，关闭的连接从 `seen` 表裁剪。IPC：`traffic_stats` / `reset_traffic_stats`。新视图 `views/Traffic.svelte`（主导航「流量统计」）：4 格 KPI、实时速率面积图、近 7 天上下行柱状图、按节点/域名/规则三维度排行（比例条 + 流量 + 次数 + 占比）与重置统计。
- **彻底去 AI 味**：`app.css` 重写为克制的 Material 3 平面体系——移除霓虹光晕（`--glow` 变为纯色 hairline 描边）、移除渐变主按钮（`theme.svelte.ts` 的 `--accent-grad` 改为纯色 `--primary`，`--on-primary` 对比度不变）、去掉脉冲光环与重阴影（卡片只用 1px 描边 + 极轻阴影）；默认边框档改为「微边框」，圆角缩到 10/16/24。
- **总览重排（FlClash 卡片节奏）**：`DASH_CARDS` 改为 系统代理 / 虚拟网卡（TUN） / 出站模式 / 实时流量 / 速率与状态 / 连通性测速 / 当前配置 / 策略组快捷 / 最近一次应用结果；两个顶层功能做成**大开关卡**（一拨即开：自动先启动内核再切模式，开关状态以 `core_status.mode` 回写，失败不会停留在「开」）；右下角新增 FlClash 标志性 **浮动运行按钮（FAB）**一键启停内核；「急救复位」移出仪表盘（保留在设置页）；删除 `last_good`、「近 60 秒采样（关窗后采集自动停止）」等内部实现文案。
- **设置页内置完整外观分区**：主题模式、7 个预设配色 + 取色器、AMOLED 纯黑、四档卡片边框、三档圆角均在设置页原地可调（带实时预览小卡），不必再找标题栏调色板；同页新增「内核管理」（当前/已安装版本、检查更新、更新说明与一键更新）与「启动与系统代理」（开机自启、启动时自动运行内核、恢复上次代理模式、复位系统代理）。
- **依赖**：桌面 crate 新增 `flate2 = { workspace = true }`（`Cargo.lock` 中早已由 `png` 间接引入，无新增下载）。

### 易用性返修（v1.9）

- **编译错误**：`obs::Rings::push_traffic` 先把样本累计进 `TrafficStats` 再 `push_back(p)` 入队（原顺序是移动后再读 `p.up/p.down`）。
- **更新后仍跑旧内核**：`workflow` 的「同一内容跳过重启」抽成 `same_content_skip(...)`，新增 `reapply_override_forced`（`write_and_apply(..., force_restart=true)`）绕过该短路——换二进制时配置字节不变，非强制路径会提前返回成功。`KernelProcess` 记录实际 `exe`，`KernelManager::sidecar_exe()` 供更新后核验；`kernel_update` 成功后把 `has_update` 置 `false` 并把 `current_version` 更新为新版本。
- **更新失败回退**：回退后强制重启旧内核并校验 `outcome.ok`，成功时重新挂载采集器并报错；若旧内核也起不来，则 `stop_kernel_and_converge` 做代理清理并明确回报两段错误。
- **自动恢复 TUN 失败**：`modes::enable_tun` 在 `activate_tun` 失败（它已先停掉普通内核）时立即 `ensure_running()` 重新拉起普通内核并挂采集器；`spawn_autostart` 不再用 `switch_mode(Direct)` 覆写用户记住的 `last_mode`，仅在 `ActiveKernel::None` 时补拉起内核 + 挂采集器。
- **TUN 切回系统代理**：`enable_system_proxy` 重启普通内核后同步 `collectors.attach`，实时流量与累计统计继续更新。
- **流量排行计数**：`observe_connections` 只在连接 ID **首次出现**时 `count += 1`，后续仅累加差分流量（长连接每 5 s 不再重复计数）。
- **重置后旧流量回流**：`reset()` 不再清空 `seen`（活跃连接累计值基线），重置后仍在传输的连接只计新差值；对应回归用例 `reset_keeps_connection_baselines_so_old_bytes_do_not_return`。
- **近 7 天窗口**：`aether-sys` 新增 `date_window(today, count)`（Hinnant 民用历算法，无 chrono），`view()` 固定输出连续 7 个本地自然日、空缺补零，`keep_days` 只持久化窗口内已结束的日子；`Persisted.days` 不再累积过期日期。回归用例 `seven_day_window_is_consecutive_and_zero_filled`、`aether_sys::date_window_is_consecutive_and_ends_at_today`。
- **TUN 更新核验与回退（复审返修）**：
  - 更新是否生效改由纯函数 `update_took_effect(active, sidecar_exe, expected_exe, reported, expected_version)` 判定：**Sidecar** 必须确实由新二进制 spawn（`KernelProcess.exe`），**TUN 不再直接判真**，而是与 Sidecar 一样必须通过控制器 `GET /version`（`KernelManager::controller_version()`）核验实际运行版本；控制器无应答一律判失败。
  - 回退前先停掉**所有**相关进程：`collectors.stop()` + `km.stop_active()` + 直接询问 helper（`TunController::status/stop`，`HelperUnavailable` / `Unsupported` 视为无 helper）+ `clear_external_controller()`，避免 Windows 下运行中的文件删不掉、也避免 `active_kernel()` 继续把已消失的 TUN 端点报告为 `Tun`。
  - 删除新版改由 `remove_installed_kernel(data_root, installed)` 负责：带重试的 `remove_file`（刚终止的进程可能短暂持锁）→ 文件仍在即返回 `Err`（调用方按回退失败处理并做代理清理）→ 再用 `paths::find_kernel` 确认它已不是 `cores/` 下会被选中的最高版本 → 清理 `manifest.json` 与空目录。
  - 回退后同样用 `update_took_effect` 核验：TUN 期望版本优先取更新前控制器实际报告的版本（再依次回落到旧路径版本与 `find_kernel()`），避免磁盘存在其它残留高版本时误报回退成功；失败信息同时带上「当前报告 / 期望 / 更新前报告」三个版本。
- **其他**：`mark_external_running` 改为记录**实际运行版本**为 `last_good`（硬失败清空后可恢复代理不变式）；新增 `Workflow::ensure_running_forced()`（无 active 订阅时更新内核也能强制重启）；混合端口在无内核运行时优先沿用上次端口（`pick_mixed_port(self.kernel.mixed_port())`），回退重启不再让系统代理指向死端口。
- **`Cargo.lock`**：桌面端依赖列表补上 `flate2`。

### 界面重做：12 列 Bento 仪表盘（v2.0）

- **壳层**：窗口默认 `1240×800`（最小 `960×640`，`tauri.conf.json` + `create_or_focus_main_window`）；画布 `#0f1013` / 侧栏 `#121317`（156px，折叠 56px，仅 1px 分隔线，去掉悬浮侧栏盒与底部状态卡）/ 卡片 `#191b20`（圆角 18px）/ 内嵌子胶囊 `#22252d`；**标题栏**（34px）左侧品牌标识 + 版本微标，中部**状态速览胶囊**（状态圆点 · 内核状态 · 出站模式 · 实时上下行速率，点击直达流量统计），右侧深浅色切换 + 细竖分隔线 + 置顶 / 最小化 / 最大化 / 关闭；外观与编辑入口收进页面 Header 的两枚 32px 圆形按钮；**移除右下角 FAB**。全部仍受 `[data-theme]` / `[data-pure-black]` / `[data-border]` / `[data-radius]` / `[data-density]` / `[data-font-size]` / `[data-motion]` 动态主题控制。
- **仪表盘**（`views/Dashboard.svelte`，12 列 Bento 网格 `repeat(12, minmax(0, 1fr))`，卡片可编辑/排序/隐藏，布局 schema 4；页面整体 `max-width: 1446px` 居中并**撑满视窗高度**）：
  - 第 1 行（6∶6）：**Hero「连接指挥」卡**（状态胶囊 + 地区圆标 + 出口 IP / 当前节点 + 运行时长 / 组织 / 混合端口，右侧 Aether Clash 专属 **圆角棱镜主控键**一键启停内核，底部内嵌 `规则 / 全局 / 直连` 等宽图文分段条）· **宽幅「实时流量」双轨卡**（上传 / 下载并列大号速率 + 峰值 + 累计，下方双曲线叠加面积图；纵轴带下限 `max(1024, peak)` 消除低流量尖刺）。
  - 第 2 行（4 × 3 列）：「系统代理」「虚拟网卡」开关卡（副文案带端口 / 状态）·「服务连通性」（2×2 品牌图标 + 延迟值，完整名称在悬停提示）·「配置与流量」（订阅名 / 更新于 / 剩余天数 + **正弦波浪进度条**；`used > 0` 时显示 `0.1%` / `<0.1%` 等真实小数并保证至少 2% 可见段）。
  - 第 3 行（7∶5，表格跨两行）：左「实时连接」高密度表格（`实时连接` / `最近请求` 胶囊 Tab + TCP / UDP 计数；数值列固定 13% ≈ 76px 不再被截成 `4…`；空态为图标 + 引导文案）· 右上「策略组」双列子卡网格（点击**带组名跳转**到代理页并滚动定位）· 右下「系统与网络」（总内存 + 双色分段条 + 内网 IP 一键复制 + 混合端口）。
- **后端**：
  - 新增 `egress_ip_info`（`async`，`spawn_blocking` 内串行探测 ip-api → ip.sb → ipinfo，内核运行时**经混合端口**取隧道出口；私有 / Fake-IP / 回环地址一律拒收，失败返回 `null`）；`WinHttpGet::get_raw_capped_via` 支持显式 HTTP 代理。
  - `local_lan_ipv4()` 不再把 TUN 的 `198.18.0.0/15` Fake-IP 当内网地址：路由探测命中虚拟段（198.18/15、100.64/10、169.254/16）时改用 `GetAdaptersInfo`（iphlpapi，手写 FFI，指针对齐缓冲）枚举真实网卡，优先有线 / Wi-Fi + RFC1918 私网地址。`IP_ADAPTER_INFO` 已补齐 SDK 中的 `BOOL HaveWins`，并用 `offset_of!` 测试钉死 64 位布局（704 字节）。
  - 回归用例：`egress_replies_are_parsed_and_private_answers_rejected`、`fake_ip_and_cgnat_ranges_are_never_lan_addresses`、`the_reported_lan_ip_is_never_a_tun_fake_ip`、`ip_adapter_info_matches_the_sdk`、`ip_addr_string_matches_the_sdk`。
- **异步竞态（复审返修）**：
  - 出口 IP 的缓存键覆盖**内核会话 / 配置版本 / 代理模式 / 出站模式 / 每个策略组当前选择**；键一变立即清空旧答案并作废在途探测，返回时再校验「仍是最新的请求且键未变」才提交，失败后按 `EGRESS_RETRY_MS` 重试。
  - 服务延迟以 `会话|版本|节点` 为键；切换节点**立即作废旧序号并清空结果**，旧出口的测速不再阻塞新出口，最新节点保证拿到一次完整测速。
  - `store.sessionId` 在内核每次由停转运行时递增，停核重启同名节点也不会接收旧结果。
- **出站目标解析（复审返修）**：
  - 新增纯函数模块 `src/lib/outbound.ts::resolveOutbound(proxies, mode)`：`rule` 走内置主选择组 `🚀 节点选择`（无该组时按「最外层 + `select` + 落到真实节点 + 成员最多」打分选出 `MATCH` 目标），`global` 读 `GLOBAL.now`，`direct` 固定 `DIRECT`；从入口组沿 `now` **递归**解析到真实节点，带访问集合防环与 16 层深度上限，空选择 / 环 / 缺组一律返回 `null` 而不猜测。
  - 状态卡、四站点测速、测速缓存键与出口 IP 缓存键**共用**解析结果：仪表盘不再取 `groups[0].now`（后端 `BTreeMap` 按名排序，`⚡ 自动选择` 排在 `🚀 节点选择` 前面，正是用户手选的那个组）。
  - `probe` 字段就是解析出的出站本身（`DIRECT` / `REJECT` 也探测：测的正是当前真实出口），仅在无法解析时为 `null`（矩阵显示 `—`，不猜节点）。
  - 内核重启（由停转运行，或重新应用订阅导致 `last_good` 变化）都会递增 `sessionId` 并把出站模式复位为 `rule`（渲染配置恒为 `mode: rule`）。
  - 回归用例：`apps/desktop/tests/outbound.test.mjs`（`npm test`，Node 内置 `node:test` + 现有 `typescript` 依赖即时转译，零新增依赖）覆盖双策略组手选、嵌套组、全局 / 直连、内置出站、环 / 空选择 / 深度上限、provider 节点缺项、未知组类型。
- **其它页面**：`代理` / `配置` / `请求` / `流量统计` / `设置` 统一接入 `.page` + `.page-head` 标题体系（导航项改为 仪表盘 / 代理 / 配置 / 请求 / 流量统计 / 设置）。

### 外观系统扩展 + 内置 TUN（v2.1）

- **默认主题模式 = 跟随系统**：主题引擎拆成纯函数模块 `src/lib/theme-tokens.ts`（预设 / 默认值 / 校验 / 色调派生，无 runes、无 DOM）与响应式控制器 `theme.svelte.ts`；`DEFAULT_THEME.mode = 'auto'`，**首次启动与「恢复默认外观」都回到跟随系统**（不再落到深色）。`sanitizeTheme()` 校验持久化数据：旧版本条目保留已知字段，新增选项取默认值，非法值一律回退默认。
- **新增三个外观维度**（弹窗与设置页同步提供、实时生效、持久化、可一键恢复）：
  - 预设配色 **7 → 10 套**（新增 青黛 `#7CC4C0` / 极光紫 `#A99BFF` / 丹砂橙 `#FBBF94`，均为低饱和高质感色）；
  - **界面密度** `紧凑 / 标准 / 舒展`（`[data-density]` 驱动 `--gap` / `--pad-y` / `--pad-x` / `--row-pad-y`）；
  - **字体大小** `小 / 标准 / 大`（`[data-font-size]` → `--ui-scale`，整站字号层级按比例缩放）；
  - **界面动效** `标准 / 减弱`（`[data-motion='reduced']` 关闭过渡与动画）。
- **修复外观分段留白**：`.seg` 由 `inline-flex` 改为 `flex`，`.seg > button` 等宽 `flex: 1` 撑满容器（主题模式 / 边框 / 圆角 / 密度 / 字号 / 动效全部等分）。
- **浅色主题降饱和**：浅色方案主色饱和度上限 `LIGHT_MAX_SATURATION = 0.58`（深色仍为 0.92），不再出现刺眼的电光宝蓝；浅色下状态徽章改用 **Tonal 浅底深字**（`[data-theme='light'] .badge.ok/warn/bad` 走 `--*-soft` 底 + 深色字），去掉大块刺眼深红底。
- **内置自动 TUN，告别手动安装**：
  - `aether-service install --owner-sid <SID>` 在**同一次提权进程内**注册（或 `sc config` 重新配置已存在的服务）**并启动**服务（`start= auto`，重启后自动恢复），`sc.exe` 全部以 `CREATE_NO_WINDOW` 调用——整个流程最多一次 UAC；
  - `modes::enable_tun` 先探测 helper 管道（`ensure_tun_helper` / 纯函数 `helper_bootstrap`）：已应答则零弹窗；未安装 / 未启动则**自动静默引导**并等待管道就绪（≤ 10 s），失败时回退普通内核并给出中文提示；
  - `commands::set_mode` 改为 `async` + `spawn_blocking`（引导期间不阻塞 WebView 主线程），`install_tun_service` / `uninstall_tun_service` 同理；
  - 设置页**移除整块「Windows TUN 服务」卡片**，仅在后台服务已安装时于「诊断与排障」底部收纳一个次级按钮「卸载内置 TUN 后台服务」。
- **回归用例**：`apps/desktop/tests/theme.test.mjs`（默认 `auto`、旧载荷迁移、10 套预设、浅色主色饱和度上限与 WCAG AA）、`aether-service`（已存在服务改为重新配置、已运行不算启动失败、参数解析）、`modes`（`helper_bootstrap` 两种分支）。

### 布局与并发一致性返修（v2.2）

- **连接表不再撑爆页面**：`.tablebox` 加 `contain: size`——滚动区不再参与网格行的固有尺寸计算，120 条连接也只在卡片内滚动（实时连接与最近请求两个分支都覆盖）；≤1199px 的六列布局下改为固定高度。
- **开关卡改为三列网格**：`.tile.compact` 由 flex 行改为 `grid-template-columns: 32px minmax(0, 1fr) 48px`，中间副文案允许换行、编辑工具栏独占一行，「舒展 + 大字号」下开关不再掉行；系统代理卡在 TUN 开启时显示「已关闭 · 当前使用虚拟网卡」。
- **代理模式操作互斥**（`AppState::mode_op`）：`switch_mode` / `stop_kernel_and_converge` / helper 安装卸载 / 复位 / 退出 / `patch_mode` 全部串行化——TUN 引导等待 UAC 时，停止内核不会再越过它。提交时按 `finish_transition()` 的**实际结果**记忆偏好（不再忽略返回值）；结果收敛到 `Direct` 或被取消时回滚已启动的内核并报错。
  - 主线程命令走 `stop_kernel_and_converge_unless_busy` / `try_begin_mode_op`（不阻塞在 UAC 后面）；`kernel_stop` / `patch_mode` 改为 `async` + `spawn_blocking`；
  - 退出时置 `shutting_down`，排队中的切换不再重启内核；健康监控在拿到锁后**复查**再清理。
- **前端忙碌状态**：新增 `runExclusive` / `runExclusiveVoid`（模式切换、规则模式、内核启停、订阅应用），第二个操作在第一个等待授权时直接拒绝；`busy` 改为栈式管理，先完成的操作不会提前释放控件。
- **TUN 卸载 / 服务状态**：
  - `run_elevated` 现在区分 **用户取消授权**（`ERROR_CANCELLED` → `ElevatedRun::Declined`）、**超时**与**真实失败**；卸载改为**先提权再拆除**，取消授权时 TUN 原样保留，成功后同步模式 / 采集器 / 普通内核；
  - 新增 `aether_sys::tun_service_state()`（`sc query`，按状态**数字**解析，不依赖系统语言）区分「已注册 / 运行中 / 过渡中 / 未注册」；设置页据「已注册」显示卸载入口（已注册但停止的服务不再丢失入口），管道探测瞬时失败不再触发重复授权。
- **切换页面回到顶部**：`App.svelte` 在 `store.tab` 变化时把共享内容容器 `scrollTop` 归零；代理页的策略组跳转定位在其后自行滚动。
- **回归用例**：`modes`（`helper_bootstrap` 覆盖已运行 / 过渡中 / 已停止 / 未注册 / 管道瞬时失败，以及 `finish_transition` 正常 / 被取消 / 收敛到 Direct 三种提交结果）。

### 已安装 VPN 自动扫描导入（v2.4）

- **启动自动发现、运行中定时同步**：桌面端首帧后立即在后台扫描，本机已安装的 Clash 兼容 VPN 配置会自动出现在配置列表；之后每 60 秒检测一次变化，并通过 `aether://vpn-sync` 事件刷新界面。配置页提供「重新扫描」按钮，不再要求用户查找或填写本地路径。
- **多客户端、递归发现**：识别 FlClash（`%APPDATA%\com.follow\clash\profiles`）、Clash Verge / Verge Rev、Mihomo Party、Clash Nyanpasu、Clash for Windows，以及 `%APPDATA%` / `%LOCALAPPDATA%` 下动态发现的其他 Clash 兼容客户端 `profiles` 根目录。每个根目录递归扫描（最大深度 8、单批 256 个文件、单文件 32 MiB），跳过隐藏目录、`providers` / `rules` / `cache` / `logs` / `runtime` 与 `profiles.yaml` 索引；运行时合并的 `config.yaml` 位于扫描根之外，不会被导入。
- **只导入真正的 Clash 配置**：`.yaml` / `.yml` 必须能解析为 YAML 映射且包含 `proxies`、`proxy-providers` 或 `proxy-groups` 之一，避免把索引文件、缓存或无关 YAML 当作订阅。不读取 VPN 的数据库、偏好设置或日志，也不单独解析配置文件中的订阅 URL 或主动发起订阅请求；配置文件原文仅保存在本机 Aether 版本目录中。
- **稳定去重与待应用版本**：profile id 由规范化后的来源路径稳定派生，并用规范路径跨目录去重；同一路径重复扫描时复用已有 profile 与自定义名称，内容 SHA-256 未变不新增版本，变化时写入新的不可变 `pending` 版本。导入不会启动内核、切换当前配置或改动系统代理 / TUN，需点击「应用待定版本」/「设为当前」后才走完整校验与应用流程。
- **模块与测试**：`aether-core::profile::vpn_scan`（动态客户端根目录、递归发现与跳过规则、内容结构校验、稳定 id 与路径去重）；`Workflow::scan_vpn_profiles` 及导入 / 嵌套发现 / 变更 / 复用 / 去重 / 不启动内核用例；Tauri 命令 `scan_vpn_profiles`、`sync_local_file`；配置页显示识别到的客户端、发现 / 导入 / 更新 / 未变化 / 失败统计，并提供单配置「同步此配置」。

## 新增依赖（轻量化取舍）

- `aether-core`：新增 `serde_yaml 0.9`、`base64 0.21`（纯 Rust，体积小）。
- 控制器客户端：**不引入 reqwest/hyper/tokio**，用 `std::net::TcpStream` 手写 HTTP/1.1 + 最小 WebSocket（`/traffic`、`/logs`）。
- 订阅下载：**不引入 TLS crate**，用 Windows 内置 **WinHTTP**（`aether-sys::http_get`）。
- 系统代理 / 开机自启 / Named Pipe / 服务：**不引入 winapi/windows 大包**，手写最小 FFI（`win_ffi.rs`，全部 `unsafe` 集中于此）。

## 设计要点（v1.1，摘要）

- **可靠性不变量**：单一下载方 + 不可变版本目录 `versions/vNNN/`；`state.json = {active, last_good, seq}` 单指针（切换写 `{新, 旧}`，G5 再写 `{新, 新}`）；`active != last_good` 启动回落 `last_good`；`state.json` 损坏回退 `state.bak.json`；双损进入「无可用历史版本」；`seq <= state.seq` 的过期请求被拒绝。
- **状态机**：内核 `Stopped / Starting / Verifying / Running / Reloading / RollingBack / Failed`，**只有 `Running` 且 `last_good` 有效才允许开启系统代理/TUN**；代理模式 `Direct / SystemProxy / Tun` 互斥，切换有顺序计划与异常收敛。
- **脱敏**：结构化白名单重建、凭据/主机/订阅 URL 占位符、URL 解析器剥离 userinfo 与 query、无法解析边界的日志行整行替换为 `<redacted:log len=N sha256:HHHHHHHH>`（终态、幂等）；字段级自检不使用整包高熵正则。
- **轻量预算（目标，待实测）**：桌面关窗后托盘 ≤ 10 MB + 内核空载 ≤ 40 MB（合计 ≤ 50 MB，TUN 服务单列）；冷启动首次 ≤ 2 s / 之后 ≤ 1.5 s；Android `:vpn` ≤ 80 MB；iOS 整个 Extension 目标 ≤ 35 MB / 验收 ≤ 45 MB。
- **合规**：整体 GPL-3.0；iOS 默认不走 App Store（进程内链接 GPLv3 内核与 App Store 条款冲突见文档 §五·合规 C）。

## 文档

- [架构调研与方案设计（v1.1）](docs/architecture-proposal.md)
- 风险与合规、iOS 分发路径分析：见文档 §五
- 五端能力矩阵：见文档 §3.4；移动端提交/回滚协议：§3.5 ②
