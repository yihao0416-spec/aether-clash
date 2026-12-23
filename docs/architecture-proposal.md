# aether-clash 架构调研与方案设计（Proposal）

| 项 | 内容 |
| --- | --- |
| 文档版本 | **v1.1（已确认 · Phase 0 结束，进入 Phase 1）** |
| 状态 | **Phase 1 · Milestone 1.1 起**（用户已确认 §6 全部待定项；工程初始化进行中） |
| 范围 | **极致轻量的全平台（Windows / macOS / Linux / Android / iOS）通用开源代理客户端**；内核 mihomo；系统代理 + TUN 双模式 |
| 已确认总纲 | ① 技术路线 A（Tauri 2 + 关窗销毁 WebView）② 平台 = Win / macOS / Linux / Android / iOS ③ 内核 mihomo，系统代理与 TUN 都做 ④ 公开发布 / 开源；**项目名 `Aether Clash` / 目录 `aether-clash`；前端 Svelte 5；iOS 默认路径 ①；五端 Phase 1→4 递进**（详见 §6.0） |
| 版本核验 | mihomo **v1.19.35**（含 `proxy-providers` 文件监听 `Fetcher.startPullLoop()`、本地 provider 与 rule-provider 的路径允许目录校验）、sing-box **v1.14.9**、Xray-core 官方文档（Hysteria / TUN 入站页）、GPLv3（§3/§6/§7/§14）、MPL 2.0（§3.2 与官方 FAQ）—— 评审阶段已核对，来源见附录 C；仍需在编码前复核的项见附录 A。**iOS/Android/macOS 的平台约束条目属待实测/待核验项，文中均已标注** |

---

## 0. 结论先行（TL;DR）

- **定位**：**极致轻量的全平台通用开源代理客户端**（五端：Windows / macOS / Linux / Android / iOS）。面向通用机场订阅开箱即用，把「安装包体积 / 常驻内存 / 冷启动 / 空闲 CPU」压到同类的低档位；**轻量是硬指标，所有数值先立目标，Phase 1 起用各端实测数据（同一测试口径）校准（§1.3、2.4、附录 B）**。
- **内核**：**mihomo 优先 + `KernelAdapter` 适配层预留 sing-box**。mihomo 原生可读机场的 Clash YAML / base64 订阅（`proxy-providers`，不必自写转换器）、`external-controller` 的 REST/WS API 最完整、单二进制、内置 TUN；**桌面三端作为独立 sidecar 子进程运行，移动两端作为库内嵌**（Android `libmihomo` 受管 `.so`；iOS `Mihomo.xcframework` 嵌入 `NEPacketTunnelProvider`——**iOS 不允许外部子进程**）。内核二进制/GPL 合规边界见 §五·合规。
- **技术栈**：**Tauri 2（Rust 共享核心 + 轻量前端 + 桌面端「关窗即销毁 WebView」）**。桌面端日常挂机时**只有 Rust 托盘进程 + mihomo 内核**，WebView 进程随窗口销毁（按需拉起），这是本方案「后台内存压到最低」的关键手段；前端在 Svelte 5 / SolidJS / 轻 React 中选一个（待定，§6.1）；移动端用 Tauri 2 的 Android/iOS 壳 + 原生桥接插件（Kotlin `VpnService` / Swift `NEPacketTunnelProvider`）。
- **五端统一架构**：**Rust Workspace 共享核心 `aether-core`** 承载跨端逻辑（订阅拉取与版本管理、渲染/覆写、`state.json` 状态机、诊断脱敏、API 客户端、内存治理），各端只实现「内核运行方式 + 系统代理/TUN 桥接 + 壳」。详见 §3.3 架构图与 §3.4 五端能力矩阵。
- **v0.5 通过评审的可靠性机制全部保留**（对五端适用，差异单独标注）：
  - **单一下载方 + 版本隔离**：订阅只由应用层下载并写入不可变版本目录 `versions/vNNN/`（主内核 `-d` = 数据根，provider / rule-provider 的 path 写相对路径；G1 带同一个 `-d`）；**生效文件永不原地覆盖**（mihomo v1.19.35 对 `type: file` 的 provider 建文件监听）。
  - **桌面端 staging 预验证**：镜像候选相对目录（source + 全部本地 `rule-providers`，逐个校验 SHA256）+ 派生 staging 运行配置（重分配端口、tun=false、不改 provider 路径、白名单 diff）→ G2–G4。**移动端严禁双开内核**，改为「主 App 轻量预检 + 写请求文件 → **VPN 进程**实测 → 通过则自己提交 G5 / 失败则自己回滚 `last_good`」的**跨进程提交协议**（`requests/<seq>.json` + 文件锁 + 单调 `seq`；主 App 被回收不影响提交/回滚；过期请求被忽略；VPN 冷启动有未决请求就继续验证）——§3.5 ②。
  - **单一指针 `state.json` = `{active, last_good}`**：切换写 `{新, 旧}`、G5 写 `{新, 新}`；任意时刻强杀只会留下两种合法组合，`active != last_good` 由**启动一致性恢复**收敛到 `last_good`。
  - **就绪判据 / 状态机**：`mihomo -t` 只证明语法合法；状态机含 **`Verifying`**，只有 `Running` 且 `last_good` 有效才允许开代理；失败回滚上一份完整版本并重新验证。
  - **系统代理分阶段快照 + 逐字段所有权恢复**（Windows 注册表 / macOS `networksetup`+SystemConfiguration / Linux gsettings·env 三端各自实现，语义一致）；**TUN 与系统代理互斥并定义切换状态机**。
  - **敏感信息**：运行时密钥文件用户级 ACL + 启动清理；诊断包结构化白名单脱敏 + 字段级自检；日志脱敏按整字段/整行替换且**幂等**（整行占位符是终态）。
- **开源与发布**：整体按 **GPL-3.0 兼容许可**开源（`LICENSE` + `THIRD-PARTY-NOTICES.md` + 可复现构建）；五端分发与安全更新见 §五。**iOS 侧必须正面处理「进程内链接 GPLv3 内核」与 App Store 分发条款的冲突**（§五·iOS 合规与路径对比），默认建议 iOS 走 TestFlight / 侧载 / 自编译，而非强求上架。
- **分期（务实递进，不五端同时开工）**：Phase 1 = 共享 `aether-core` + **Windows MVP（系统代理 + TUN 提权服务 + 关窗销毁 WebView + 版本隔离/回滚 + 通用订阅开箱）** → Phase 2 = macOS / Linux + 通用客户端完整体验 + 开源发布流水线 → Phase 3 = Android（`VpnService` + `libmihomo`）→ Phase 4 = iOS（`NEPacketTunnelProvider` + 数据面 spike + 内存预算压测）+ 可选 `SingBoxAdapter`。
- **还需你敲定**：第六节 4 个细节（前端框架、iOS 分发方式、分期认可度、默认名称/端口）。**在你确认前不进入编码。**

---

## 一、项目定位与需求边界

### 1.1 定位

`aether-clash`（显示名 **Aether Clash**）= **极致轻量的全平台通用开源代理客户端**。

- **通用**：面向任何拿得到订阅链接的普通用户——主流机场的 Clash YAML / Base64 节点列表 / 常见节点 URI 链接都能一键导入、开箱可用；不要求用户手写 YAML 或懂协议。
- **轻量是硬指标**（不是「顺手优化」）：安装包体积、常驻内存、冷启动时间、后台空闲 CPU 四条曲线都要压到同类客户端（Electron 系 ~100MB+ 包 / 数百 MB 内存）的一个数量级以下；详见 §1.3 的目标预算与 §3.2 / §3.5 的实现手段。
- **五端统一**：Windows / macOS / Linux / Android / iOS；代码以 Rust 共享核心 + 轻量前端 + 各端薄桥接的方式复用，而不是五套实现。
- **开源**：整体以 GPL-3.0 兼容许可公开，构建可复现。
- 代理能力完全委托成熟开源内核（mihomo），本项目只做「配置编排 + 内核托管 + 系统集成 + 可观测 + 轻量外壳」五件事。

### 1.2 边界：做什么 / 不做什么

| 维度 | ✅ 本项目做 | ❌ 本项目不做（或明确后置） |
| --- | --- | --- |
| 客户端 | 订阅拉取与版本管理、覆写/合并、内核托管（桌面 sidecar / 移动内嵌）、系统代理与 TUN 双模式、托盘/状态栏、流量/连接监控、节点测速与策略组切换、一键排障 | 通用「多订阅市场」、账号体系、云同步运营、插件市场 |
| 服务端 | 无（纯客户端） | 自建/部署机场服务端面板（不纳入本项目） |
| 协议栈 | 完全委托给内核 | 自研协议实现 |
| 平台 | 五端：Windows、macOS、Linux、Android、iOS | 路由器 / 嵌入式（仅当未来有需求再评估） |
| 分发 | 开源代码 + 各端安装包/便携包 + 校验与安全更新 | 应用商店强上架（App Store 与 GPLv3 的冲突见 §五，默认不作为目标） |

> **必须区分的两条边界**：①「纯客户端」（只消费订阅）与「客户端 + 自建节点管理」——后者涉及 VPS、证书、防火墙、面板，不在本项目内。②「系统代理模式」与「TUN 模式」——**两者都做**（用户已拍板），但语义不同：系统代理只影响遵循系统代理设置的应用（TCP/部分 UDP，桌面三端可行，移动端无全局系统代理可写）；TUN 在系统网络层接管全部流量（桌面需提权服务/helper，移动端由系统 VPN 接口提供）。二者**互斥**，切换状态机见 §3.5 ④。

### 1.3 轻量化目标与预算（全部为**项目自定目标 / 待实测**，Phase 1 起分端写入 `docs/benchmarks.md`）

> **这是项目自己的预算，不是平台官方保证值**；每项在 Phase 1/2/3/4 用可复现脚本测量并把实测写回。参考量级：Electron 系客户端常见安装包 100MB+ / 常驻数百 MB；本项目目标是后台常驻低一个数量级。**关于 iOS 的 50MB**：它是社区反复引用的经验值（随设备型号、iOS 版本、是否开启后台任务而变，**Apple 未把它作为固定硬限公布**）——本项目据此换算成更保守的**项目预算**：Extension 目标 ≤ 35MB、**验收线 ≤ 45MB**，且**统计对象是整个 Extension 进程**（Go 运行时 + mihomo + 缓存 + 已加载规则），不是「内核单独内存」。

| 指标 | Windows 桌面 | macOS / Linux 桌面 | Android | iOS |
| --- | --- | --- | --- | --- |
| 安装包 / 分发体积 | ≤ 15 MB（不含内核）/ ≤ 40 MB（含内核） | 同量级 | APK ≤ 25 MB（含裁剪后的 `libmihomo`） | IPA ≤ 30 MB |
| 后台常驻内存（关窗 / 退后台） | **托盘进程 ≤ 10 MB + 内核（空载）≤ 40 MB，合计 ≤ 50 MB**；TUN 提权服务进程单独记（≤ 5 MB），**不计入**上面合计 | 同量级 | `:vpn` 进程（含 Go 运行时 + 内核）≤ 80 MB | **整个 Extension 进程 ≤ 35 MB（验收线 ≤ 45 MB）**；其中内核空载 ≤ 15 MB、100 连接 ≤ 28 MB |
| 开窗瞬时增量 | WebView2 进程树（browser / renderer / GPU / utility）60–150 MB，**仅开窗期间**；关窗销毁后应回落 | 同量级 | UI 在主 App 进程 | UI 在主 App 进程；Extension 不加载 UI |
| 冷启动 | **首次**双击 → 可操作 **≤ 2 s（含首次创建 WebView）**；**之后**（WebView 已缓存）≤ 1.5 s | ≤ 2 s | ≤ 1 s | 隧道建立 ≤ 3 s |
| 空闲 CPU（无流量） | ≤ 0.3 %（单核 5 分钟均值） | 同量级 | ≤ 0.5 % | ≤ 1 %（受系统唤醒频率约束） |
| 内核内存（mihomo 进程 / 实例） | 空载 ≤ 40 MB / 100 连接 ≤ 70 MB | 同量级 | 空载 ≤ 25 MB / 100 连接 ≤ 55 MB | 空载 ≤ 15 MB / 100 连接 ≤ 28 MB（并受「整个 Extension ≤ 35 MB 目标 / 45 MB 验收」约束） |

**测量口径（统一，写入 `docs/benchmarks.md`）**：

- 每项记录**设备型号 / OS 版本 / 构建号**，3 次取中位数；不同机器结果不混用。
- **Windows**：分别记录 ① UI/托盘主进程 ② mihomo 内核进程 ③ TUN 提权服务进程 ④ **WebView2 进程树**（WebView2 是多进程模型：browser / renderer / GPU / utility，按**进程树**求和；并核实关窗后进程树**确实退出**——若有残留进程，计入「关窗后常驻」）；RSS 注明读的是哪个列（工作集 / 私有工作集）。
- **macOS / Linux**：记录 UI 进程树 + 内核 + helper（macOS 的 `SMAppService` helper、Linux 的 systemd 服务）。
- **Android**：`adb shell dumpsys meminfo` 的 `:vpn` 进程 PSS；分别记空载 / 10 / 100 连接。
- **iOS**：以**整个 Extension 进程**的 `phys_footprint`（Instruments / `os_proc_available_memory` 作参考）为准；记空载 / 10 / 100 连接 / **持续 10 分钟峰值**；**机型与 iOS 版本必填**。
- 冷启动：从用户触发（双击 / 点图标）到主界面可交互；Windows 另记「首次创建 WebView 耗时」与「第二次起耗时」两个数。
- **`GOMEMLIMIT` 是 Go 运行时的软限制（soft memory limit）**：它不会硬性阻止分配超限，只是让 GC 更积极地把堆压回目标附近；因此 iOS 达标要靠「整体限流 + 实测峰值」，不能只设一个环境变量就当作达标依据。

**怎么达到**（详见 §3.2、§3.5，iOS 专项见 §3.5 ⑥）：

1. **桌面端关窗即销毁 WebView**（Tauri 2 的窗口关闭不 `hide`，而是销毁 webview；托盘常驻的只有 Rust 进程 + 内核，点托盘再重建窗口）。
2. **极简前端**（Svelte 5 / SolidJS 编译期框架，产物小、运行时轻；不引入重型 UI 库与图表库）。
3. **内核侧轻量化配置**：按需加载轻量 `rule-set`（避免全量 GeoSite/GeoIP 常驻）、收敛连接/日志环形缓冲上限、限制并发测速数、日志级别默认 `warning`。
4. **移动端**：iOS 按上面的项目预算治理——`GOMEMLIMIT`（软限制）+ GC 调优、禁用全量地理库、连接历史只留短环形缓冲、单并发测速（§3.5 ⑥）；Android 代理跑在独立 `:vpn` 进程，UI 退后台不拖累代理进程。
5. **不做的事情**：不内嵌浏览器引擎（Electron）、不打包完整图标/字体集、不做插件系统、不做后台常驻的更新守护进程。

### 1.4 通用客户端的开箱体验（不写 YAML 也能用）

| 通用用户场景 | 设计 |
| --- | --- |
| 拿到一条订阅链接（Clash YAML / Base64 节点列表 / 常见 URI） | 「粘贴 → 导入」一步完成；格式自动识别（`aether-core` 识别；mihomo 可直读的原文交给 `proxy-providers: type: file`）；识别失败给出可读原因与排障提示 |
| 不想写分流规则 | 内置**预设分流模式**（如「规则模式：国内直连 / 全局 / 仅代理列表」），一键切换；高级用户可再改 `override.yaml` / 覆写脚本 |
| 节点多、选择困难 | 默认自动建「自动选择（url-test）」+「手动选择」策略组；一键批量测速与按延迟排序；节点名可搜索/过滤 |
| 订阅会过期 / 流量用完 | 首页显示订阅流量与到期（`Subscription-Userinfo`），到期前提示；订阅可设自动更新 |
| 出问题不知道哪一步坏 | 一键诊断：订阅是否拉到 → 配置是否通过校验 → 内核是否就绪 → 节点是否加载 → 代理端口是否通 → 系统代理/TUN 是否生效；诊断包可导出（脱敏） |
| 不想每次手动开 | 开机自启（可配）、上次代理模式记忆、最小化到托盘/状态栏 |

### 1.5 自研的差异化价值

市面上已有大量优秀客户端，自研的价值不在功能数量，而在于：

1. **轻**：后台只有内核 + 极小外壳；关窗不占 WebView 内存；移动端按 §1.3 项目预算实测达标。
2. **通用**：订阅格式开箱即用、预设分流、可诊断——普通用户不需要懂 YAML。
3. **可改 / 可审计**：开源、可复现构建；订阅处理规则、托盘交互按自己的习惯来。
4. **可靠**：内核版本与校验和固定、不做静默更新；订阅版本隔离与真回滚；系统代理异常必有兜底且不覆盖用户设置；TUN 与系统代理互斥有状态机。
5. **内核解耦**：`KernelAdapter` 抽象，未来 mihomo 换 / 加 sing-box 不改 UI。

---

## 二、开源生态调研与亮点吸收

### 2.1 代理内核横向对比

#### mihomo（原 Clash.Meta，MetaCubeX/mihomo）

- **语言 / 协议**：Go；**GPL-3.0**。
- **协议覆盖（出站）**：Shadowsocks（含 2022 系列）、VMess、VLESS（含 **Reality** / xtls-rprx-vision / utls）、Trojan、Hysteria / Hysteria2、TUIC、WireGuard、SSH、Snell、HTTP / SOCKS5。
- **配置**：**Clash YAML**（Clash 生态实际通行的格式）。支持 `proxies` / `proxy-providers`（`type: http` 或 **`type: file`**）/ `proxy-groups` / `rules` / `rule-providers` / `sub-rules`。
- **订阅兼容**：高。`proxy-providers` 可直接读取 Clash YAML、base64 节点列表等常见形态，也可用 `override` 做方言修正（如 UDP、TFO、节点名过滤）；对内核直读不了的方言才需要应用侧转换。
- **分流**：`DOMAIN/SUFFIX/KEYWORD`、`IP-CIDR`、`GEOIP`、`GEOSITE`、`RULE-SET`、`PROCESS-NAME/PATH`、逻辑规则 `AND/OR/NOT`、`SUB-RULE`、`MATCH`；策略组 `select` / `url-test` / `fallback` / `load-balance`（**`relay` 策略组已在 mihomo 中移除**，不再列入）。
- **DNS**：`enhanced-mode: fake-ip` + `fake-ip-filter`、`nameserver-policy`、`respect-rules`、`dns-hijack`、DoH/DoT/DoQ；`dns.listen` + `GET /dns/query` 可做 DNS 行为诊断。**`dns-hijack` 在各平台并非万能**，官方文档列明 Windows / macOS 等平台存在限制（见 五·3）。
- **TUN**：**内置**（基于 sing-tun），支持 `stack: system/gvisor/mixed`、`auto-route`、`auto-detect-interface`、`strict-route`、`route-exclude-address`。
- **控制 API**：`external-controller`（默认 `127.0.0.1:9090`，带 `secret`）提供 REST + WebSocket；v1.19.35 已确认含 `/providers/rules`、`/dns/query`。完整配置重载用 `PUT /configs?force=true`，`PATCH /configs` 仅用于部分字段更新。
- **资源**：Go 单二进制；量级对比需实测，见 2.4。
- **风险点**：`RULE-SET` / `GEOSITE` 规则集下载失败时的启动体验；配置文件字段繁多易写错；**订阅初始化失败可能只写日志而不使 `-t` 失败**（见 3.5 ②）。

#### sing-box（SagerNet/sing-box）

- **语言 / 协议**：Go；**GPL-3.0-or-later**，并附带名称使用限制（不得用 sing-box 名称做推广）—— 见仓库 LICENSE。
- **协议覆盖**：与 mihomo 高度重合且更偏「协议实验室」——SS、VMess、VLESS（Reality/Vision）、Trojan、Hysteria / Hysteria2、TUIC、WireGuard（**1.11 起以 `endpoints` 形式声明 WireGuard 等端点**）、**ShadowTLS**、**AnyTLS**、Tor、SSH 等；入站 `tun / mixed / socks / http / redirect / tproxy / shadowtls`。
- **配置**：**JSON**（1.11 引入规则 `action` 与 `endpoints`，1.12 引入新 DNS 格式等，**跨版本迁移成本高**，见官方 migration 文档）。规则集为二进制 `.srs`（`sing-geosite` / `sing-geoip`）。
- **订阅兼容**：中低。不直接读 Clash YAML / base64 链接，需要转换（`subconverter`、Sub-Store 或应用侧解析），是 Hiddify 等客户端的核心工作量之一。
- **分流**：路由 `rules` + `rule_set` + `action`（route / reject / hijack-dns / sniff / resolve），DNS 与路由分离设计，概念比 mihomo 干净但学习曲线更陡。
- **DNS / TUN**：TUN 与 `auto_route` / `auto_detect_interface` 是 sing-box 的强项，也是客户端实践中 TUN 使用最广的内核（经验判断，非权威基准）。
- **控制 API**：Clash API 兼容模式（`experimental.clash_api`）+ V2Ray API 统计；**v1.14.9 已确认含 `/connections` 与节点延迟测试接口**，但整体兼容面仍小于 mihomo 原生（其余端点以源码为准）。
- **风险点**：配置版本破坏性变更频繁、文档偏学术化、社区教程相对少。

#### Xray-core（XTLS/Xray-core）

- **语言 / 协议**：Go；**MPL-2.0**（文件级 copyleft，修改其源文件需回馈；对闭源整合最友好）。
- **协议覆盖（出站）**：VLESS（Reality / Vision / XTLS / XHTTP 等抗封锁前沿）、VMess、Trojan、Shadowsocks（含 2022）、WireGuard、SOCKS / HTTP；**官方文档已列出 Hysteria 2 出站**；**未见 TUIC 出站**（以官方出站文档为准）。抗封锁强项在 Reality / XTLS 系，不在 UDP 系协议。
- **配置**：JSON。
- **TUN**：**官方文档已提供原生 `tun` 入站**，不再是「核心不含 TUN」；但桌面客户端里 TUN 的主流实践仍多用 sing-box / mihomo，Xray 的 TUN 成熟度与平台差异**待实测**。
- **订阅兼容**：低 —— 不直接读 Clash YAML / base64 链接，需要转换。
- **控制 API**：gRPC（HandlerService / StatsService / Commander），没有现成 HTTP REST；GUI 集成成本最高（v2rayN 等需自建包装层）。
- **定位**：**服务端首选 / 协议补充**，桌面客户端首期内核仍选 mihomo。

#### 对比总表（依据：mihomo v1.19.35、sing-box v1.14.9、Xray 官方文档，来源见附录 C）

| 维度 | mihomo | sing-box | Xray-core |
| --- | --- | --- | --- |
| 开源协议 | GPL-3.0 | GPL-3.0-or-later（附名称使用限制） | MPL-2.0 |
| 配置格式 | YAML | JSON（版本变更频繁） | JSON |
| 机场订阅兼容度 | ★★★★★ 原生可读 | ★★☆ 需转换 | ★☆ 需转换 |
| Hysteria 2 | ✅ | ✅ | ✅（官方文档已列） |
| TUIC | ✅ | ✅ | ❌（官方出站文档未见，需再确认） |
| Reality | ✅ | ✅ | ✅（最前沿） |
| 策略组 / 分流生态 | ★★★★★ | ★★★★ | ★★ |
| TUN 能力 | 内置（sing-tun） | 内置（原生，客户端实践最广） | **原生 `tun` 入站**（官方文档已列，成熟度待实测） |
| FakeIP / DNS 精细化 | ★★★★★ | ★★★★ | ★★ |
| 控制 API 对 GUI 友好度 | ★★★★★ REST+WS | ★★★★ Clash API 兼容（已确认 `/connections`、节点延迟接口）+ V2Ray API | ★★ gRPC |
| 单二进制 / 跨平台 | ✅ | ✅ | ✅ |
| 适合本项目 | **首期内核** | **可选后续适配（Phase 4）** | 服务端 / 协议补充 |

### 2.2 优秀开源客户端拆解

| 项目 | 技术栈 | 内核 | 值得吸收的设计 |
| --- | --- | --- | --- |
| **Clash Verge Rev** | **Tauri 2**（Rust 后端 + React/TS 前端） | mihomo | **Service Mode 提权**（安装系统服务，TUN / 系统代理免每次 UAC）；Profile 增强（Merge / Script 覆写链）；配置文件版本化与回滚；WebDAV 备份；托盘菜单直接切策略组；验证了 Tauri + sidecar 路线可行 |
| **FlClash** | **Flutter**（Dart + `dart:ffi`） | mihomo（编译为动态库 FFI 嵌入） | 单代码库覆盖桌面 + Android；FFI 内嵌内核免子进程管理；移动端 VpnService 做 TUN；订阅覆写脚本 |
| **Hiddify**（Hiddify-Next） | **Flutter** + Go 侧 `hiddify-core` | **sing-box** | 把「订阅 → 多格式解析 → sing-box 配置」的转换做得最完整（Clash YAML / base64 / v2ray 链接）；订阅合并；DNS 与 TUN 一键配置 |
| **Clash Party**（原 Mihomo Party） | **Electron** | mihomo | **Profile 覆写（YAML Merge + JS Script）**；订阅转换与去重；节点延迟/丢包可视化；TUN 通过本地服务 |
| **GUI.for.SingBox**（同系列 GUI.for.Clash） | **Wails**（Go 后端 + Vue3） | sing-box / mihomo | **插件化 + 多内核共存**（同一外壳切不同内核）；内核版本管理与更新；配置片段复用；Go 后端天然易做内核库内嵌 |
| **v2rayN** | C# / Avalonia（v7 起跨平台） | **多内核**：Xray-core、sing-box、mihomo 可选 | **多内核编排**：同一订阅可按协议挑不同内核；测速/延迟批量测试 |
| **Sub-Store** | Node.js（Express）+ Vue | —（订阅中间件） | **Operator 管线**：把订阅处理抽象为可组合的算子链（过滤/改名/去重/排序/合并/格式化）；脚本沙箱；「订阅适配层」与客户端解耦 |

### 2.3 提炼：本项目要吸收的 8 条设计

1. **内核与 UI 解耦**：UI 只通过一层 `KernelAdapter` 与内核对话，换内核不改界面。
2. **Profile 覆写 / 合并管线**：订阅原文不可变，覆写（Merge YAML / JS 脚本 / UI 选项）作为独立层，可按顺序叠加、可回滚。
3. **内核交给订阅原生解析**（mihomo 关键红利）：能用 `proxy-providers` 就别自己解析节点列表——自写解析器是 bug 的主要来源。**但订阅文件由应用层下载并按版本隔离存放**（见 3.5 ①），内核只读版本目录内不可变的文件。
4. **提权服务化（Service Mode）**：需要特权的操作（TUN 等）抽到常驻系统服务，UI 以最小权限运行，避免每次 UAC。
5. **系统代理 ↔ TUN 无缝切换**：模式是状态机，切换时先停旧模式再启新模式，并有「当前实际状态」探测与界面一致化；**系统代理写入值可追溯、可核对所有权**。
6. **实时可观测**：`/traffic`、`/connections`、`/logs` WebSocket 直推 + 环形缓冲绘制曲线，连接表可单条断开。
7. **测速与故障转移**：节点延迟批量测速（`/proxies/:name/delay`）、策略组 `url-test`/`fallback` 定时探测。
8. **崩溃与失败安全**：写前落盘**分阶段快照**（`intent` / `written`）、恢复时**逐字段**比对并保留用户修改；内核「语法校验」与「实际可用」分开判定（`Verifying` 状态），候选先在隔离实例验证、通过后原子切换版本指针，失败回滚到**保留着的上一份完整版本**并重新验证。

### 2.4 资源占用：对比依据与待实测说明

- 三款内核均为 Go 单二进制，**官方均未提供可复现的资源基准**，本文不做「谁更省内存」的结论。
- 可确定的结构性因素：连接数、规则/规则集规模、TUN 流量栈、日志级别、fake-ip 表规模对内存的影响，远大于内核实现本身的差异；客户端内存大头通常在 GUI 运行时（WebView / Flutter / Electron）。
- **实测计划（Phase 1 起分端执行，结果写入 `docs/benchmarks.md`）**：同一份固定订阅（节点数 N 固定），记录冷启动时间、RSS（空载 / 100 连接 / 1000 连接）、空闲 CPU、安装包体积；桌面端对比「开窗 / 关窗（WebView 已销毁）」两种状态与三款壳（Tauri / Wails / Flutter 空壳）量级；移动端按 §1.3 的五端目标逐项验收（iOS 在 Extension 内测 JetSam 临界点）。**在实测完成前，本文所有体积/内存数字（含 §1.3 预算表、3.2 表）都是目标值或量级参考，不作为结论。**

---

## 三、架构设计与技术选型建议

### 3.1 内核路线（已确认：mihomo 优先，预留适配层）

| 路线 | 优点 | 缺点 | 结论 |
| --- | --- | --- | --- |
| **A. mihomo 优先** | 订阅原生可读、API 最全、单二进制、TUN 内置、文档/社区最厚 | 规则集/配置字段多；内核是 GPLv3 | ✅ **已定**（用户拍板） |
| B. sing-box | TUN 实践广、路由模型干净、协议前沿 | 订阅需转换（最大成本）、配置跨版本破坏性变更、Clash API 兼容面较窄 | Phase 4 作为可选 `SingBoxAdapter` |
| C. 双内核并行 | 灵活 | 配置渲染、覆写、状态管理全做两套 | 不做，仅预留接口 |

**五端怎么跑同一个 mihomo（这是五端架构的第一分叉）：**

| 平台 | 内核形态 | 理由 / 约束 |
| --- | --- | --- |
| Windows / macOS / Linux | **sidecar 子进程**（单文件可执行，位于数据目录 `cores/<version>/`） | 独立进程崩溃不拖垮 UI；`external-controller` 走 `127.0.0.1` 随机端口 + 一次性 secret；可做 **staging 双实例**预验证（§3.5 ②） |
| Android | **`libmihomo` 原生库**（Go 编译为 `c-shared`/`gomobile` 产物 `.so` → `.aar` / `jniLibs` 受管打包） | 移动端无稳妥的「fork/exec 自己解压的可执行文件」路径（Android 10+ 对可执行文件有 **W^X** 限制），库内嵌是主流客户端的通行做法；由 Kotlin 侧经 JNI 控制，**跑在独立 `:vpn` 进程** |
| iOS | **`Mihomo.xcframework` 进程内嵌入** | **iOS 不允许外部 sidecar 子进程**；必须在 **Network Extension（`NEPacketTunnelProvider`）** 进程内运行；整个 Extension 要压在 §1.3 的**项目预算**内（目标 ≤ 35 MB / 验收 ≤ 45 MB；社区经验值 ~50 MB 是 Jetsam 阈值参考，**不是 Apple 公布硬限**，需按 §1.3 口径实测）→ §3.5 ⑥ |

**其他共同约定：**

- 定义 `KernelAdapter` 接口（见 3.3），首期只实现 `MihomoAdapter`（YAML 渲染 + mihomo API）；**同一套渲染/覆写逻辑五端共用**，只有「内核运行方式」不同。
- 内部数据结构不存 Clash YAML，而是存「配置文档 + 覆写层」；渲染阶段由适配器决定输出 YAML 还是 JSON → 将来加 `SingBoxAdapter` 时，UI 与 Profile 管线零改动。
- **版本锁定清单 `cores.lock.json`**：mihomo 版本号 + 各平台产物 SHA256（Win x64/arm64、macOS universal、Linux x64/arm64、Android arm64/armv7/x86_64、iOS xcframework）。**桌面端**由拉取脚本/更新器按清单下载并校验（不静默更新）；**移动端**内核随安装包发布（受系统签名约束），清单用于构建期校验与发布审计。
- **合规后果立刻要认清**：Android / iOS 均为**进程内链接** GPLv3 内核 → 按 §五·合规，**整个应用以 GPL-3.0 发布**；因此开源策略（用户已选「公开发布/开源」）与内核许可天然一致。

### 3.2 应用技术栈（已确认：Tauri 2 + 极简前端 + 关窗销毁 WebView）

| 方案 | 体积/内存（目标 / 待实测） | 系统集成 | 开发效率 | 跨平台 | 结论 |
| --- | --- | --- | --- | --- | --- |
| **Tauri 2**（Rust 后端 + 轻前端） | 安装包小；**关窗后常驻仅 Rust 进程**（§1.3 目标：外壳 ≤ 10MB） | **强**：Rust 直调 Win32/macOS/Linux API、服务、命名管道 | 中（Rust + TS 双栈） | 桌面三端 + **Android/iOS 移动端壳** | ✅ **已定** |
| Wails v2/v3 | 同量级 | 强（Go） | 中高 | 仅桌面 | 备选（不采用） |
| Flutter | 中偏高内存 + NDK 体积 | 弱到中 | 中高 | 桌面 + 移动 | 备选（不采用） |
| Electron | 安装包大、多进程内存高 | 中 | 最高 | 桌面 | ❌ 与轻量目标冲突 |

**前端框架对比（轻量优先，待你确认，见 §6.1）**

| 候选 | 产物大小 / 运行时 | 响应式模型 | 生态 | 评价 |
| --- | --- | --- | --- | --- |
| **Svelte 5** | 极小（编译期消解框架，产物通常几十 KB 级） | Runes 细粒度信号 | 中 | ✅ **默认推荐**：体积/性能与开发体验均衡 |
| **SolidJS** | 极小（同量级） | 细粒度信号 | 中偏小 | 备选：与 Svelte 5 接近，JSX 写法对 React 用户友好 |
| **轻 React**（React + 少依赖 / 或 Preact 兼容） | 中等（运行时需自带） | 虚拟 DOM | **最大** | 仅当需要依赖 React 生态组件时选 |

> 无论选哪个，约束一致：**不引重型 UI 组件库、不引重型图表库**（流量曲线用 Canvas 手绘 / 轻量库），构建开启 tree-shaking 与体积预算门禁（CI 检查产物超过阈值即失败）。

**推荐：Tauri 2（Rust 后端 + Vite 前端 + mihomo）+「关窗即销毁 WebView」常驻架构。** 理由：

1. 轻量：桌面后台只有两个进程（Rust 壳 + 内核）；WebView 只在开窗时存在。
2. 系统集成最强：三端系统代理、TUN helper、托盘/状态栏、开机自启、命名管道/权限提升都是 Rust 原生代码。
3. 一核五端：`aether-core` 共享，移动端用 Tauri 2 的 Android/iOS 项目壳 + 平台插件（Kotlin/Swift），UI 代码复用。

**桌面端「关窗即销毁 WebView」常驻设计（v1.0 新增，核心轻量化手段）**

| 状态 | 进程/组件 | 内存（目标） |
| --- | --- | --- |
| 关窗（托盘常驻） | `aether-clash.exe`（Rust：托盘 + 内核管理 + 系统代理 + API WS）+ `mihomo` 子进程 | **外壳 ≤ 10 MB + 内核** |
| 开窗（用户点托盘/快捷键） | 上述 + 一个 WebView 进程（WebView2 / WKWebView / WebKitGTK） | +60–150 MB（**仅开窗期间**） |
| 关闭窗口 | **销毁 WebView**（不是 `hide`），Rust 侧保留全部状态与订阅连接 | 回落 |
| 再次开窗 | 重建窗口 → 前端从 Rust 侧 IPC 拉取状态快照（不重新初始化内核、不重新拉订阅）→ 秒开 | — |

实现要点：
- Tauri 侧窗口关闭事件改为「**销毁 webview 窗口而非隐藏**」，并阻止退出（`prevent_exit` 语义按平台实现）；只有托盘菜单「退出」才真正退出（按所有权规则还原系统代理后停内核）。
- **状态唯一归属 Rust（`aether-core`）**：前端无本地持久化状态；开窗时一次性 hydrate，避免「关窗丢状态」。
- 平台差异：Windows 用常驻 WebView2（Evergreen，需在安装器里检测/引导安装）；macOS 用系统 WKWebView；**Linux 用 WebKitGTK，内存比前两者高**——Linux 的目标预算要单独实测，必要时允许「关闭窗口后彻底退出 UI 进程、仅留 systemd 用户服务跑内核」的备选形态（§6.4 默认值已列出，可一并确认）。
- 移动端不使用该模式：Android/iOS 主 App 的 UI 由系统按内存压力回收，代理留在独立的 VPN 进程/Extension 里（§3.5 ⑥）。

### 3.3 五端统一架构（Rust 共享核心 + 平台桥接 + 分形态内核）

```mermaid
flowchart TB
    subgraph UI["UI 层"]
        DUI["桌面窗口（按需拉起 · 关窗销毁 WebView）<br/>Tauri 2 · Svelte/Solid/轻 React"]
        MUI["移动端 UI（Tauri 2 Android/iOS 主 App）<br/>退后台可被系统回收"]
        TRAY["托盘 / 状态栏 / 快捷开关"]
    end

    subgraph CORE["aether-core（Rust Workspace · 五端共享；桌面单进程 · 移动端：主 App 进程承载 PE/SM/OBS，VPN 进程承载 KM/AD/API）"]
        PE["Profile Engine（订阅唯一下载方）<br/>拉取 → versions/vNNN → 覆写链 → 渲染 → G1"]
        SM["State & Recovery<br/>state.json（active / last_good）· 启动一致性恢复 · 提交串行锁"]
        KM["Kernel Manager<br/>状态机（含 Verifying）/ 端口与密钥 / gate 与回滚"]
        AD["KernelAdapter<br/>MihomoAdapter（首期）｜SingBoxAdapter（预留）"]
        API["Kernel API Client<br/>REST + WebSocket"]
        SYS["System Proxy Controller<br/>分阶段快照 · 逐字段所有权恢复（桌面三端）"]
        TUN["Tunnel Controller<br/>TUN ↔ 系统代理 互斥状态机（五端）"]
        OBS["Observability<br/>流量 / 连接 / 日志 / 脱敏 / 诊断包"]
        MEM["Memory Governor<br/>环形缓冲上限 · 并发限流 · iOS 预算"]
        NETL["Net Fetcher<br/>仅应用层 HTTPS：订阅 / 更新源"]
    end

    subgraph BRIDGE["平台桥接（每端一份薄实现）"]
        BW["Windows<br/>注册表+WinINet · Wintun · Service + Named Pipe"]
        BM["macOS<br/>networksetup / SystemConfiguration · utun · SMAppService Helper"]
        BL["Linux<br/>gsettings / env · tun / tproxy · systemd 或 CAP_NET_ADMIN"]
        BA["Android（Kotlin 插件）<br/>VpnService · tunFd · protect()"]
        BI["iOS（Swift 插件）<br/>NEPacketTunnelProvider · App Groups IPC"]
    end

    subgraph KERNEL["mihomo 内核（分形态）"]
        KD["桌面三端：sidecar 子进程<br/>external-controller 127.0.0.1:随机端口 + secret"]
        KA["Android：libmihomo.so 进程内<br/>（:vpn 进程）"]
        KI["iOS：Mihomo.xcframework 进程内<br/>（NE Extension 进程 · 内存预算 ≤35/45MB）"]
    end

    subgraph OS["操作系统网络栈"]
        OSD["WinINet / 注册表 / Wintun"]
        OSM["SystemConfiguration / utun"]
        OSL["gsettings / tun / tproxy"]
        OSA["Android VpnService"]
        OSI["Network Extension"]
    end

    DUI <-->|Tauri IPC（桌面壳内）| OBS
    MUI <-->|同进程读取状态| OBS
    DUI --> PE
    MUI -->|主 App 进程内：渲染 + 提交请求| PE
    TRAY --> KM
    TRAY --> SYS
    PE --> KM
    PE --> NETL
    SM <--> PE
    SM <--> KM
    KM --> AD --> KD
    KM --> AD --> KA
    KM --> AD --> KI
    API <-->|localhost HTTP / WS| KD
    API <-->|进程内 JNI| KA
    API <-->|进程内 FFI| KI
    OBS <--> API
    SYS --> BW
    SYS --> BM
    SYS --> BL
    BW --> OSD
    BM --> OSM
    BL --> OSL
    TUN -->|跨进程：Service / helper| BW
    TUN --> BM
    TUN --> BL
    TUN -->|跨进程：VpnService / NEVPNManager| BA
    TUN --> BI
    BA -->|进程内 JNI| OSA
    BA -->|tunFd / 进程内| KA
    BI -->|进程内 FFI| OSI
    BI -->|packetFlow ↔ 内核| KI
    MUI -.->|跨进程 IPC：写 requests / 读 state·results<br/>（Binder · App Groups + 文件协调 + 文件锁）| BA
    MUI -.->|同上| BI
    BA -.->|VPN 进程内：实测 → 提交 / 回滚（无人值守）| KM
    BI -.->|同上| KM
    MEM --> KI
    MEM --> KA
```


### 3.4 五端能力矩阵（同一套核心，五种桥接）

> 下表「待验证」表示依赖平台限制或需要工程实测，已列入附录 A 待复核清单。

| 维度 | Windows | macOS | Linux | Android | iOS |
| --- | --- | --- | --- | --- | --- |
| 进程模型 | Tauri 2 桌面（关窗销毁 WebView） | 同 Windows | 同 Windows（Linux 另允许「无 UI 常驻服务」备选） | Tauri 2 Android 壳 + `:vpn` 独立进程 | Tauri 2 iOS 主 App + **NE Extension 进程** |
| 内核形态 | mihomo sidecar 子进程 | 同 | 同 | `libmihomo.so` 进程内（JNI） | `Mihomo.xcframework` 进程内（Swift 绑定） |
| 系统代理 | ✅ 注册表 `Internet Settings` + WinINet 刷新（v0.5 设计保留） | ✅ `networksetup` / SystemConfiguration（需分别设 HTTP/HTTPS/SOCKS；快照与所有权恢复） | ⚠️ 部分：GNOME gsettings / KDE 配置 / 环境变量（**按桌面环境尽力而为**，不保证全应用生效） | ❌ 无全局系统代理可写（由 App 自检测并提示；部分 App 支持手填 HTTP 代理） | ❌ 无（系统级只经 NE） |
| TUN | ✅ Wintun + 提权 Windows 服务 | ✅ `utun` + SMAppService 注册的 privileged helper | ✅ `/dev/net/tun` + systemd 服务或赋 `CAP_NET_ADMIN` | ✅ `VpnService` 建立 `tunFd`（**唯一系统级接管方式**） | ✅ `NEPacketTunnelProvider`（唯一方式） |
| 权限/提权 | 安装一次服务 → 日常免 UAC | 安装一次 helper → 日常免反复授权 | 安装时赋权 / polkit | 首次开 VPN 系统弹授权框 | 首次连接系统弹「允许 VPN 配置」 |
| 数据根 / IPC | `%LOCALAPPDATA%\<app>\` | `~/Library/Application Support/<app>/` | `~/.local/share/<app>/` | App 私有目录；主 App ↔ `:vpn` 走 Binder 或带文件锁的共享文件 | **App Group 共享容器**（主 App ↔ Extension；按 Apple 要求协调读写 + 文件锁） |
| 与内核通信 | `127.0.0.1` 随机端口 + secret REST/WS | 同 | 同 | 进程内 API（JNI；具体通道编码前定） | 进程内 API（Extension 内 FFI）；**主 App ↔ Extension 是跨进程 IPC**（App Groups 文件 + Darwin 通知） |
| 提交 / 回滚执行者 | 应用进程自己（`state.json` + 主内核复验） | 同 | 同 | **VPN 进程**（读主 App 写的 `requests/<seq>.json`，自己实测并写 `state.json`/`results/`；主 App 只提交请求、只读结果） | **Extension 宿主进程**（同左） |
| staging 预验证 | ✅ 双实例镜像校验（v0.5） | ✅ 同 | ✅ 同 | ⚠️ **不双开**：主 App 轻量预检 + 提交请求 → `:vpn` 内实测 → 失败回滚 `last_good` | ❌ **禁止双开**（内存预算）：同移动端策略 |
| 后台常驻 | 关窗后仅托盘进程 + 内核 | 同 | 同 / 或 systemd 用户服务 | 代理在 `:vpn` 进程；UI 可被回收 | 代理在 NE Extension；主 App 可被回收（**回收不影响回滚**，见 §3.5 ②） |
| 内存约束 | 后台：托盘 ≤ 10 MB + 内核 ≤ 40 MB；TUN 服务单列 | 同 | 同（WebKitGTK 单独实测） | `:vpn` 进程 ≤ 80 MB | 整个 Extension ≤ 35 MB 目标 / ≤ 45 MB 验收（**项目预算**，见 §1.3） |
| 分发 | 便携 zip / NSIS 安装器（签名） | DMG（公证）；**Mac App Store 沙盒形态与 TUN/helper 冲突，默认不做** | AppImage / deb / rpm | APK + AAB | **不走 App Store**：Ad Hoc IPA（限已注册设备）/ TestFlight（外部测试首构建需 Beta 审核）/ 自编译——各渠道条件见 §五·合规 C |
| 风险等级 | 低（已验证路径） | 中 | 中（桌面环境碎片） | 中高（W^X、后台存活、厂商 ROM） | **最高**（内存预算 + 审核 / GPL + 权限模型 + packetFlow 对接待验证） |

**三条硬约束（贯穿全文）**：
1. **iOS 不许外部进程** → mihomo 只能**进程内**，且整个 Extension 要压在 §1.3 的项目预算内（§3.5 ⑥）。
2. **Android 10+ W^X** → 不能「动态释放可执行文件再 exec」，只能用 `.so` 库或受管二进制；本方案选 `libmihomo.so`。
3. **移动两端的系统级接管只有 VPN 接口**（`VpnService` / NE）→ 移动端「TUN」即 VPN 隧道，没有独立的「系统代理」模式可切。

### 3.5 核心模块设计

#### ① 订阅解析与覆写引擎（Profile Engine）

**唯一责任方**：订阅的下载、缓存、解析、转换**只由应用层（Profile Engine）负责**；内核不再联网拉订阅，只读应用层落盘的本地文件。这样「校验的内容」= 「实际生效的内容」。

```
订阅 URL / 本地文件 / 手动粘贴
   │ ① fetch（仅应用层）：UA、If-Modified-Since / ETag、超时、重定向上限
   │    解析响应头 Subscription-Userinfo（upload/download/total/expire）与 Content-Disposition（订阅名）
   │    内容写入**新的候选版本目录**（绝不触碰当前生效文件）：
   │      <数据根>/profiles/<id>/versions/vNNN/source.<ext>  ← 写 .tmp → fsync → 计算 SHA256 → 原子 rename
   ▼
② 识别来源格式：Clash YAML ｜ base64 节点链接列表 ｜ sing-box JSON ｜ 单节点 URI
   │    内核（mihomo proxy-provider）能直读的格式 → 原文直接给内核，不做解析
   │    直读不了、或需要改名/过滤 → 应用侧做**确定性**转换，产物同样落在该候选版本目录内
   ▼
③ 目录布局（**数据根 = 主内核的 `-d`**，所有 provider 路径都在 mihomo 允许的目录之内）
     <数据根>/                                   ← 主内核 -d
       profiles/<id>/versions/vNNN/
           source.<ext>    下载原文（SHA256 记入 meta.json；写入后**只读，永不原地覆盖**）
           final.yaml      覆写链渲染结果
           meta.json       版本元信息（source/final 哈希、渲染输入哈希、时间、节点数、gate 结果、内核版本）
       profiles/<id>/state.json       **唯一的指针事实来源**：{"active":"vNNN","last_good":"vMMM"}（移动端另含 "seq" 与 requests/ results/，见 ② 移动端协议）
       profiles/<id>/state.bak.json   上一次成功提交的状态（state.json 损坏时的回退）
       profiles/<id>/override.yaml / script.js   用户覆写（跨版本复用，不属于版本）
       runtime/<session>/config.yaml  主内核本次会话运行配置（含 secret，仅本次会话存在，见 五·9）
   ▼
④ 覆写链（按序应用）：内置补丁 → override.yaml → script.js → UI 选项片段（DNS / 规则模式 / 端口）
   ▼
⑤ 渲染 versions/vNNN/final.yaml
   - proxy-providers 使用 **type: file** + path 写成**相对数据根的路径**
     `./profiles/<id>/versions/vNNN/source.<ext>`（mihomo v1.19.35 校验本地 provider 路径必须位于其允许目录（`-d` 之下））
   - v1.19.35 对 type: file 的 provider 建文件监听 ⇒ 生效文件绝不能被原地改写
   - 仅「订阅 URL 下载」用 HTTPS；provider 的 health-check 是延迟探测，不是再拉订阅
   - 规则集：默认模板用本地 file（或预下载），不依赖内核启动时在线拉取；
     **本地 rule-providers 的 `path` 也写成相对数据根的路径**（如 `./resource/rule-templates/x.yaml`），
     与 provider 路径同一套规则 → staging 只需镜像目录，不必改路径
   - mixed-port 等端口 = 运行时决策的 `RuntimePorts`（与系统代理写入值同源）
   ▼
⑥ G1 静态校验：`mihomo -t -d <数据根> -f <数据根>/profiles/<id>/versions/vNNN/final.yaml`
   ——**必须带主内核实际的 `-d`**，否则相对路径的 proxy-provider / rule-provider 解析结果与运行时不一致；
   只证明语法/结构合法，不初始化订阅
   ▼
⑦ 隔离验证（staging 内核）——**仅桌面三端执行**（移动端不双开内核，改用轻量预验证，见 ② 末尾与 §3.5 ⑥）；
   **不复用候选 final.yaml 原样启动，而是镜像目录 + 生成独立的 staging 运行配置**：
   a. 建 staging 主目录 <数据根>/runtime/staging-<id>/，作为 staging 自己的 `-d`
   b. **按候选的相对路径镜像复制**候选依赖的全部本地文件到 staging 主目录内的同名相对路径：
        · 候选订阅源：profiles/<id>/versions/vNNN/source.<ext>
            → staging-<id>/profiles/<id>/versions/vNNN/source.<ext>
        · 候选 final.yaml 中**全部本地 `rule-providers` 文件**（`type: file` 的 `path`：
          版本目录内的与模板目录内的都要）→ 在 staging 主目录下按同一相对路径复制
        · 候选里其它以 `type: file` 引用的本地文件（如本地 proxy payload）同样镜像
        · 每个被复制文件都校验 SHA256 与「候选版本 meta / 模板清单」记录的哈希一致；
          缺失或哈希不符 → 判候选失败并中止 staging
      → 相对路径在 staging 的 `-d` 下**解析结果与主内核完全一致** ⇒ 派生配置时
        **不需要改写任何 `proxy-providers[*].path` / `rule-providers[*].path`**
   c. 由 final.yaml 派生 staging-<id>/config.yaml，**只允许以下差异（白名单）**：
        · 全部监听端口重分配：mixed-port / port / socks-port / redir-port / tproxy-port / listeners
          → 从操作系统重新申请的空闲端口（申请后立即写入并启动；启动失败可换端口重试 ≤2 次）
        · external-controller → 127.0.0.1 + 另一个临时端口 + **独立的 staging secret**
        · tun.enable 强制 false；移除 tunnels / sub-rule 中依赖特定端口的项
        · dns.listen（若存在）→ 移除或改为临时端口
        · 运行期写路径改为 staging 内部（相对 staging 的 -d）：cache / profile store / 日志文件 / external-ui 等
        · log-level 收紧（减少日志噪声）
        · 白名单**不含** provider / rule-provider 路径改写（目录已镜像，路径保持一字不改）。
          若某个 mihomo 版本无法靠镜像目录满足路径检查、必须改写，则把
          `proxy-providers[*].path` / `rule-providers[*].path` 显式加入白名单，并且改写后必须校验
          「目标文件存在 ∧ 位于 staging 主目录内 ∧ SHA256 == 镜像源哈希」
      → 派生后做**一致性校验**：staging-<id>/config.yaml 与候选 final.yaml 做结构化 diff，
        **diff 只允许落在上述白名单字段**；出现白名单之外的差异 → 中止 staging（记内部错误），
        避免「验证的是 A、生效的是 B」
   d. 派生的 staging 配置先过一次 `mihomo -t -d staging-<id> -f staging-<id>/config.yaml`，
      再启动 staging（`-d staging-<id> -f staging-<id>/config.yaml`）→ G2（临时 controller 的 /version）
      → G3（节点已加载）→ G4（对 **staging 自己的临时 mixed-port** 探测）
   e. 无论成败：结束 staging 进程 → 删除 staging 主目录；异常退出后下次启动按 `runtime/staging-*` 前缀统一清理
   f. staging 全程不触碰系统代理、不写 state.json、不碰主内核
   ▼
⑧ 切换 + 主内核复验（**一次原子写，不再是两个独立指针**）：
     state.json 原子写为 {"active":"vNNN","last_good":"vMMM(原值)"}（tmp → fsync → rename）
     → 主内核 PUT /configs?force=true 指向 vNNN 的 final.yaml（或按新版本重启）
     → 对**主内核**重跑 G2 / G3 / G4
   ▼
⑨ 通过 → state.json 再原子写一次 {"active":"vNNN","last_good":"vNNN"}，并把旧值留存为 state.bak.json（= G5）
     未通过 → 见 ② 的失败与回滚闭环（把 state.json 写回 {"active":"vMMM","last_good":"vMMM"}）
```

设计要点：

- **原文不可变 + 覆写分层**：任何时候都能看到「机场原始配置」与「最终配置」的 diff。
- **版本隔离（消除文件监听竞态）**：v1.19.35 的 `Fetcher.startPullLoop()` 对 `proxy-providers` 的 `P.File` 建文件监听，文件一变化就触发更新——因此对「生效路径」的原地覆盖会让**未校验的新订阅提前进入内核**。本设计用「版本目录只追加、不覆盖 + 指针切换」消除竞态：内核能监听到的变化，只可能来自一次已经通过验证的切换（切换后内容与候选逐字节一致，触发重读也无害）。
- **单指针事实来源（消除双指针分叉）**：`state.json` 一个文件同时保存 `active`（内核当前应加载的版本）与 `last_good`（最近一次通过 G1–G5 的版本）；**移动端另加 `seq`（最近确认的提交序号）** 与 `requests/` / `results/`（见本节下方「移动端的提交、验证与回滚协议」）。桌面端切换 = 一次原子写 `{active: 新, last_good: 旧}`；G5 通过 = 再原子写一次 `{active: 新, last_good: 新}`。**任意时刻被强杀，磁盘上只会出现两种合法组合**：`active == last_good`（已确认）或 `active != last_good`（切换已发生、尚未确认）。
- **启动一致性恢复**：读 `state.json`（不可解析 → 退回 `state.bak.json`；两者皆不可用 → 走「无可用历史版本」分支：停内核、不动系统代理、提示重新导入/选择版本）。
  - `active == last_good` → 按该版本启动；
  - `active != last_good` → **判定上次切换未完成确认：以 `last_good` 启动**，并把 `active` 复位为 `last_good`（原子写），未确认的 `vNNN` 目录保留但降级为普通候选，界面提示「上次切换未完成，已回到 vMMM」。
- **G5 写盘失败 / 回滚指针也写不进**：G5 失败 → 先尝试写 `{active: last_good, last_good: last_good}` 并重载复验；若**这次写也失败**（磁盘满、权限、文件被占）→ **不依赖磁盘状态**，直接进内存态 `Failed`：停内核 → 按所有权规则还原系统代理 → 提示磁盘问题。此时磁盘上仍是 `{active: 新, last_good: 旧}`（`active != last_good`），磁盘修好后重启会由「启动一致性恢复」自动落回旧版。
- **回滚有真数据**：`last_good` 不只是哈希，而是**保留完整的上一版目录**（`source.<ext>` + `final.yaml` + `meta.json`）。回滚 = `state.json` 写回 `{active: vMMM, last_good: vMMM}` → 重载/重启 → **重新跑 G2–G4**。哈希仅用于完整性比对，不承担「恢复内容」的职责。
- **保留与清理**：任何时刻保留 `state.json` 中的 `active`、`last_good` 版本 + 最近 K 个版本（K=3，可配）；`last_good` 版本永不自动清理；只清理既非 active 也非 last_good 且未被当前会话引用的旧版本；候选验证失败也先留档（`failed/<ts>/`）再按清理策略回收。
- **提交串行化**：所有会改 `state.json` 的操作（手动刷新、定时刷新、用户改覆写、切换 Profile）共用**一把异步互斥锁（1 permit）**；进行中时后续触发排队，定时触发遇「已在更新中」则跳过并记一条日志；UI 展示 `UpdateState`（Idle / Fetching / Rendering / Staging / Applying / RollingBack）。
- **同内容跳过（条件收紧）**：只有「订阅内容 + 覆写（`override.yaml` / `script.js`）+ UI 选项 + 渲染模板版本 + 端口等渲染输入」**全部未变**——等价于重新渲染出的 `final.yaml` 与 `last_good` 版本**字节相同**——且当前 `Running`、`last_good` 有效时，才跳过 staging 与切换。**不能只看 source SHA256**：订阅没变但用户改了覆写时，仍然必须重新渲染并走完整验证。
- **内置默认骨架**：默认 DNS（`fake-ip` 预留、`nameserver` 走 DoH）、默认规则模板（`GEOIP,CN,DIRECT` 类保守骨架）、默认策略组（`select` 主组 + `url-test` 自动组）。
- **订阅元信息**：带 ETag / If-Modified-Since；`Subscription-Userinfo` 展示在首页（与版本一起记录数值即可）。
- **多订阅聚合**（Phase 2）：参考 Sub-Store 的 Operator 思路——过滤、改名、去重、合并，作为可排列的步骤存在 Profile 元信息里。

#### ② 内核生命周期与进程守护（Kernel Manager）

- **状态机**（`/version` 应答 ≠ 可用）：

```
Stopped ──spawn──▶ Starting ──/version ok──▶ Verifying ──G3+G4 ok──▶ Running
                                                 │ 失败                │ 应用新配置(切换后)
                                                 ▼                     ▼
                                              RollingBack ◀──失败── Reloading ──G2 ok──▶ Verifying
                                                 │
                            重载旧版并复验通过 ──▶ Running      复验失败/无历史版本 ──▶ Failed
任意状态 ──(退出/致命错误)──▶ Stopping ──▶ Stopped
```

  - **`Verifying`**：进程已起来（`/version` 成功），但**节点尚未确认加载、出口尚未确认可用**；此状态前端的「系统代理」「TUN」开关置灰。
  - **系统代理的开启前提**：`state == Running` **且** `last_good` 有效。处于 `Starting` / `Verifying` / `Reloading` / `RollingBack` / `Failed` 时不允许新开系统代理；若这时系统代理原本就开着（例如更新期间），保持不动并在状态落定后按结果处理（成功→继续；回滚失败→按所有权规则还原）。
  - 状态变化统一向前端广播。
- **端口与密钥**：决定 `RuntimePorts`（mixed / socks / controller），冲突则换空闲端口；生成一次性 `secret`（进程内随机）与随机 controller 端口。**端口先定、再渲染、再写系统代理**，三处同源。
- **启动流程**：写本次会话运行时配置（用户级 ACL，见 五·9）→ `spawn` sidecar → 轮询 `GET /version`（≤5s）→ 进入 `Verifying` → 跑 G3、G4 → 通过则 `Running` 并写 `last_good`（首次启动即成功时也写）。
- **健康检查**：每 15s 查 `/version`；连续 3 次失败 → 判定僵死 → 重启（重启必须重新走 `Starting → Verifying`，不得直接回 `Running`）。
- **守护重启**：指数退避（1s → 2s → 4s → … 上限 30s）；重试耗尽进入 `Failed`，**触发系统集成层按所有权规则还原系统代理**并弹窗（附最后 200 行日志）。

**每次应用配置必须按序通过以下 gate（`mihomo -t` 通过 ≠ 可用）：**

| Gate | 何时跑 | 检查内容 | 失败处理 |
| --- | --- | --- | --- |
| **G1 静态校验** | 渲染后、staging 前 | `mihomo -t -d <数据根> -f <候选 final>` 退出码 0（**带主内核同一个 `-d`**，使相对路径的 provider / rule-provider 解析与运行时一致） | 候选直接判失败，**不启动 staging、不动 `state.json`/主内核**；stderr 翻译为可读提示 |
| **G2 控制面就绪** | `Starting` / `Reloading` 后（staging 与主内核各跑一次） | `GET /version`（带 secret）≤5s | 主内核：重启一次后重试 G2；**重试仍失败 → 走回滚**（见下表）；staging：候选判不可用 |
| **G3 节点已加载** | `Verifying` | `GET /providers/proxies` 目标 provider 存在且 `proxies` 非空；`GET /proxies` 策略组成员非空；同期订阅 `/logs` 捕获 provider 初始化错误 | 候选/切换判失败 → 回滚 |
| **G4 出口就绪** | `Verifying` | 对**该实例实际 mixed-port** 做 TCP connect；经该端口请求 204 探测 URL（5s，允许 1 次重试）；staging 用**自己的临时 mixed-port**，主内核用 `RuntimePorts.mixed` | 回滚 |
| **G5 确认提交** | 主内核复验通过后 | 原子写 `state.json` = `{"active":"vNNN","last_good":"vNNN"}`（tmp → fsync → rename），并把旧值留存为 `state.bak.json`；`meta.json` 记录版本号、source/final 哈希、内核版本、节点数、时间 | 见下表「G5 写盘失败」 |

**失败与回滚闭环（逐情形，覆盖 G2 重试耗尽、G5 写盘失败、无可用历史版本、切换未确认时被强杀）：**

| 情形 | 处理 | 系统代理 |
| --- | --- | --- |
| 首次导入，无 `last_good`，候选/首次启动验证失败 | 无回滚目标：结束 staging、`state.json` 保持未设置、主内核停在未运行；失败产物留档 `failed/<ts>/`；报失败阶段与原因 | **不动**（若此前是本应用开着则按所有权规则还原） |
| 有 `last_good`，候选在 staging 失败（G1–G4 任一，或 staging 白名单 diff / 复制哈希校验失败） | `state.json` 从未改动，主内核仍跑旧版 → `UpdateState=Idle`、状态保持 `Running`，报「更新失败，仍使用 vMMM」 | 保持 |
| staging 通过，但**主内核切换后复验**失败（G2 重试耗尽 / G3 空 / G4 不通） | `state.json` 写回 `{"active":"vMMM","last_good":"vMMM"}` → `PUT /configs?force=true` 重载（或重启）→ **重新跑 G2–G4** → 通过则 `Running`（`last_good` 仍为 vMMM）；仍不通过则 → 下一行 | 保持至复验结束 |
| 回滚后复验也失败 | 停内核 → 按所有权规则还原系统代理 → `Failed` + 弹窗（失败阶段 + 最近 200 行日志摘要）；`last_good` 标记「不可用」 | **按所有权规则还原** |
| 无可用历史版本（`state.json` 与 `state.bak.json` 均不可解析/缺失，或 `last_good` 指向的版本目录缺失、哈希不符） | 视同「无回滚目标」：不尝试切换，停内核；提示「需重新导入订阅或选择版本」 | **不动** / 若由本应用开启则按所有权规则还原 |
| **G5 写盘失败**（磁盘满、权限、文件被占用） | **不把本次切换计为成功**：先尝试把 `state.json` 写回 `{"active":"vMMM","last_good":"vMMM"}` 并重载复验；复验通过 → `Running` + 提示「无法记录可用版本，请检查磁盘/权限」；**若这次写也失败** → 停内核、进内存态 `Failed`（磁盘上仍是 `active != last_good`，修好后重启由「启动一致性恢复」自动落回 vMMM）；无上一版或复验不通过 → `Failed` | 按上一行规则 |
| **切换后（`state.json` 已写 `{active: 新, last_good: 旧}`）在主内核复验完成前被强杀** | 下次启动发现 `active != last_good` → **以 `last_good`（旧版）启动**，把 `active` 复位为 `last_good`（原子写）；未确认的 `vNNN` 目录保留为普通候选，提示「上次切换未完成，已回到 vMMM」 | 按逐字段规则恢复（不依赖 state 判定） |
| 更新进行中用户点退出 | 等当前提交走到安全点（或强制结束 staging、清理其 `-d` 目录与 `runtime/staging-*`）→ 走优雅关闭 | 按所有权规则还原 |

- **为什么需要 G3**：mihomo 在**应用配置时**才初始化 `proxy-providers`，订阅初始化失败**可能只在日志里出现**、不使 `-t` 失败；只信 `-t` 会把「配置合法但零节点」的订阅记成可用。
- **回滚的原子性**：`state.json` / `state.bak.json` 一律「写 `.tmp` → `fsync` → `rename`」；任何一次写入都是完整状态（两个字段一起变），**不存在「active 换了、last_good 没换」的分叉窗口**——`active != last_good` 本身就是一个**被定义过的合法中间态**，由启动一致性恢复收敛。切换只改指针，不动任何已被内核监听的版本文件；版本目录内文件只读，任何「修正」都必须生成新版本 `v(N+1)`。
- **失败产物留档**：`profiles/<id>/failed/<ts>/`（候选 final + gate 失败摘要 + 相关日志，不含 secret），便于事后定位。
- **staging 的资源与清理**：staging 主目录固定在数据根下的 `runtime/staging-<id>/`（作为 staging 自己的 `-d`），其中**按候选的相对路径镜像**了候选 source 与候选引用的全部本地 `rule-providers` 文件（逐个校验 SHA256），并放**派生的 staging 运行配置**（全部监听端口重新申请、tun 强制 false、独立 secret、运行期写路径指向 staging 内、log-level 收紧；**provider / rule-provider 路径不改写**，靠镜像目录让相同相对路径在 staging 的 `-d` 下解析到同一内容）；先过 `mihomo -t -d staging-<id>` 与白名单结构化 diff 才启动。staging 端口来自操作系统重新申请的空闲端口（不由 `RuntimePorts` 分配、不写系统代理），启动失败可换端口重试 ≤2 次；无论成功失败都 `kill` 并删目录，异常退出后下次启动按 `runtime/staging-*` 前缀统一清理。
- **优雅关闭**：① 按所有权规则还原系统代理 → ② 关 TUN（若有）→ ③ 停内核 → ④ 删除本次会话运行时配置与残留 staging 目录 → 退出。
- **单实例**：互斥锁（Windows 命名互斥量 / 文件锁），防双开端口冲突。
- **日志**：内核 stdout/stderr 摘要 + `/logs` WebSocket 合流到环形缓冲（默认 2000 行）；**写入前对 URL query、secret 等做 masking**；支持导出。

**移动端（Android / iOS）的提交、验证与回滚协议（v1.1 重写；严禁双开内核）**

**角色划分（关键：提交与回滚的决定者是 VPN 进程，不是主 App）**

- **主 App 进程**：拉订阅 → 渲染 `final.yaml` → 轻量预检 → 写候选版本目录 → **提交一个带版本号与序号的请求文件**。**主 App 不写 `state.json`、不做 G5 确认、不写回旧版**——它随时可能被系统回收。
- **VPN 进程**（Android `:vpn` 进程 / iOS Extension 宿主）：**唯一**的验证者与提交者——读请求 → 在内核里实测（等价 G2–G4）→ 通过则自己写 G5 确认；失败则**自己把 `state.json` 写回 `last_good` 并重载旧版**。
- **跨进程同步**：共享容器 / 私有目录里的文件一律 `tmp → fsync → rename` 原子写；**并发靠「文件锁 + 单调序号」串行化**（iOS 还须按 Apple 共享容器的要求协调读写，避免主 App 与 Extension 同时写同一文件；Android 用 `flock` 或直接走 Binder 串行）；每个请求与结果都带 `request_id` 与 `seq`。

**协议文件**：

```
requests/<seq>.json  { request_id, seq, profile_id, target_version, created_at }   ← 主 App 写
state.json           { active, last_good, seq }                                     ← VPN 进程写（seq = 最近确认的提交序号）
results/<seq>.json   { request_id, seq, result: "committed" | "rolled_back", active, last_good, reason }  ← VPN 进程写
```

**规则**：

1. **VPN 进程**发现 `seq > state.seq` 的请求 → 以 `target_version` 启动并实测：
   - 通过 → 原子写 `state.json = {active: target, last_good: target, seq: N}` + `results/N.json(committed)`；
   - 失败 → 原子写 `state.json = {active: last_good, last_good: 原值, seq: N}` + `results/N.json(rolled_back, reason)`，并重载 `last_good`；
   - **过期请求（`seq <= state.seq`）一律忽略**——重放/迟到不会覆盖已确认状态。
2. **VPN 进程冷启动（修正 v1.0 的「一律回滚」）**：
   - 有未决请求（`seq > state.seq` 且无结果）→ **继续把它验证完**（通过→提交；失败→回滚）——主 App 不在也能自己走完；
   - 无未决请求但 `active != last_good` → 这才是「提交中断且请求已丢失」→ 以 `last_good` 启动并把 `active` 复位为 `last_good`；
   - `active == last_good` → 按该版本启动。
   - 桌面端**不变**（单进程内提交，没有「另一进程持有未决请求」的情况），仍按 v0.5 的 `active != last_good → 回 last_good`。
3. **主 App 只读结果**：展示 `state.json` 与 `results/`；主 App 被回收不影响 VPN 进程完成确认/回滚；主 App 回来时按 `state.json` + 最新 `results/` 还原界面。
4. 清理：`results/` 只保留最近 20 条；已确认的 `requests/` 删除。

| 阶段 | 桌面三端 | 移动端（Android / iOS） |
| --- | --- | --- |
| G1 静态校验 | `mihomo -t -d <数据根>`（主内核同 `-d`） | 主 App 进程内用 Go 导出的「配置预检」入口做 G1 等价检查（不启完整内核） |
| 订阅/结构预检 | staging 双实例 G2–G4 | **轻量预检**：① provider/rule-provider 文件存在且 SHA256 与清单一致；② provider 数 ≥ 1 且预期节点数 > 0（对比上次成功版本）；③ 端口/字段白名单检查；④ 可选：单节点 TLS 握手探活 |
| 提交 | 单进程：`state.json` 写 `{active: 新, last_good: 旧}` → 主内核复验 → G5 写 `{新, 新}` | 主 App 写 `requests/<seq>.json`；**VPN 进程**读请求 → 起内核 → 等 `Ready`（等价 G2）→ 读 provider 节点数（等价 G3）→ 本地端口探测（等价 G4）→ **自己写 `state.json`（G5）与 `results/`** |
| 端到端验证（G2–G4） | staging + 主内核各一次 | 只在 VPN 进程内做一次（切换后实测） |
| 回滚 | 同进程内写回 + 重载 + 重新验证 | **VPN 进程自己**写回 `state.json = {active: last_good, last_good, seq: N}` + 重载旧版 + 写 `results/N.json(rolled_back)`；若 VPN 进程重建失败 → 断开 VPN、内核停在未运行态，主 App 下次唤起按 `state.json` 展示失败原因 |
| 失败产物 | `failed/<ts>/` | 同（App 私有目录 / App Group 容器）；iOS Extension 日志经共享容器落盘供主 App 导出 |

**必须作为 Phase 3/4 验收一等公民的三个场景**：

- **(a) 主 App 在验证途中被系统回收** → VPN 进程照常完成提交或回滚；主 App 下次唤起读到一致结果（`state.json` 与 `results/` 对齐）。
- **(b) VPN 进程在写确认前重启/被杀** → 启动时发现未决请求 → 继续验证或回滚；不丢请求、不误判。
- **(c) 旧请求迟到**（主 App 重试/崩溃后重发旧 `seq`）→ 被 `seq <= state.seq` 拒绝，不覆盖已确认状态。

- 移动端 `state.json` 比桌面多一个 `seq` 字段（单指针语义不变：`active`/`last_good` 仍是一个文件里一次原子写的两个字段）。
- 移动端**不做 staging 的代价**是「只有真起内核才暴露的问题（规则集加载失败、端口占用）要在切换后才发现」——由「切换后实测 + VPN 进程侧自动回滚 `last_good`」兜住。

#### ③ API 通信层（REST + WebSocket）

首期只对接 mihomo 的 `external-controller`（`127.0.0.1` + 随机端口 + 一次性 `secret`，请求头 `Authorization: Bearer <secret>`）。端点按 **mihomo v1.19.35** 核对（来源见附录 C）：

| 能力 | 端点 |
| --- | --- |
| 版本 / 健康 | `GET /version` |
| 配置查询 | `GET /configs` |
| 部分配置更新 | `PATCH /configs`（仅 patchable 字段，如 `mode`、`log-level`） |
| **完整配置重载** | `PUT /configs?force=true`（body 传 `path`） |
| 策略组与节点 | `GET /proxies`、`PUT /proxies/:name`（选中节点 / 展开 `Selector` / `GLOBAL`） |
| 延迟测试 | `GET /proxies/:name/delay?url=&timeout=`、`GET /group/:name/delay?url=&timeout=` |
| 订阅提供者 | `GET /providers/proxies`、`GET /providers/proxies/:name`、`PUT /providers/proxies/:name`（重新加载该 provider）、`GET /providers/rules`（v1.19.35 已确认） |
| DNS 诊断 | `GET /dns/query?name=&type=`（v1.19.35 已确认） |
| 实时流量 / 连接 / 日志 | WebSocket `/traffic`、`/connections`、`/logs?level=`；`DELETE /connections/:id`、`DELETE /connections` |
| 内存 / 规则 / 缓存 | `GET /memory`、`GET /rules`、`POST /cache/fakeip/flush`（TUN 阶段） |

后端把这层封装成强类型 `ApiClient`；前端**不直接**访问内核端口，只调后端 IPC command，后端通过 WebSocket 把流量/连接/日志以事件推送。

#### ④ 系统集成层（System Integration）

**系统代理（桌面三端；Windows 为首期实现）—— 端口同源 + 所有权校验：**

> 以下字段名以 Windows 注册表为例（`fields = ProxyEnable / ProxyServer / ProxyOverride`）。macOS 与 Linux 沿用**同一套快照语义与逐字段恢复判定**，只是把「字段」映射到各自的设置项（见本节末「系统代理三端字段映射」表）。**移动端没有系统代理这一层**（Android/iOS 的接管只有 VPN 接口）。

- **端口不写死**：`ProxyServer` 使用 `RuntimePorts.mixed`（由内核管理器在渲染前决定，冲突则自动换端口）；默认首选 7890 仅是初始值。
- **快照 `proxy-snapshot.json`** 字段：
  - `phase`：`intent`（已决定写入并落盘，尚未确认写成功）/ `written`（注册表回读确认完成）；
  - `fields`：本应用**实际会改写的字段列表**（Phase 1 为 `ProxyEnable` / `ProxyServer` / `ProxyOverride`）；`AutoConfigURL`（PAC）等未改字段只做记录，**永不参与还原**；
  - `written`：上述 `fields` 的目标值（含实际 `ProxyServer=127.0.0.1:<实际端口>`、`ProxyOverride=<local>;127.0.0.1;::1;局域网段`）；`original`：写入前每个 `fields` 的原值（**存在则记，缺失则在还原时按「删除该值」处理**）；
  - `port` / `sessionId` / `writtenAt` / `kernelConfigHash`。
- **写入顺序（分阶段落盘，任一时刻被强杀都能判定）**：
  1. 读 `fields` 的完整原值；
  2. 写快照 `phase=intent`（tmp → `fsync` → rename）；
  3. 逐字段写注册表（`ProxyEnable=1`、`ProxyServer`、`ProxyOverride`）；
  4. WinINet `InternetSetOption`（`SETTINGS_CHANGED` + `REFRESH`）；
  5. 回读确认 → 快照更新为 `phase=written`（tmp → `fsync` → rename）。
- **恢复判定（不看 `phase`，一律逐字段比对——因此 `intent` 快照同样会被处理）**：
  1. 处理范围限定为 `snapshot.fields`（不动任何未改字段）；
  2. 对每个 `f ∈ fields`：当前值 == `original[f]` → 不动；当前值 == `written[f]` → 记入「待还原」；其它值 → 记入「被接管」，**保留用户/他方的值**；
  3. 汇总：
     - 待还原集合为空，且被接管集合为空（全部字段都等于原值）→ 视为尚未写入或已自行恢复 → **只清理快照**；
     - 待还原集合非空（无论快照是 `intent` 还是 `written`，即覆盖「完全写入」与「写了一半」）→ **只写回待还原的那些字段**，刷新 WinINet，清理快照；
     - 待还原集合为空但存在被接管字段 → **外部接管**：不写注册表，清理快照并提示；下次开启系统代理前先询问；
     - 快照缺失 / 无法解析 → 不写注册表；仅当 `ProxyServer` 恰为本机默认端口且 `ProxyEnable=1` 时提示「可能残留」，由用户确认后清理。
  - 关键点：**强杀发生在「注册表已写、`phase=written` 未落盘」之间时，启动恢复仍会命中 `intent` 快照并按逐字段规则还原**——恢复逻辑不看 `phase`，只看「当前值 vs 快照」，因此不存在「快照停在 `intent` 就被跳过」的窗口。
- **场景处理表**：

| 场景 | 系统代理动作 | 说明 |
| --- | --- | --- |
| 内核崩溃、守护重启中 | 保持不动 | 重启窗口内连接短暂失败属预期（重启须重新过 `Verifying`） |
| 守护重试耗尽 / 回滚复验失败（Failed） | 按所有权规则还原 | 然后提示并退出代理模式 |
| 正常退出 | 还原 | 优雅关闭第一步 |
| 应用被强杀 / 断电（快照 `written`） | 无动作（可能指向死端口） | 下次启动逐字段判定恢复 |
| **写入注册表后、`phase=written` 落盘前被强杀** | 无动作 | 下次启动命中 `intent` 快照，逐字段比对：已写的字段还原为原值，用户后改的字段保留 |
| 部分字段写入成功、部分失败（写注册表时出错） | 立即按逐字段规则回滚已写部分 | 不依赖快照阶段，同样走判定逻辑 |
| 用户手动改系统代理（任一字段 ≠ `written`） | 该字段不覆盖 | 视为用户接管；`fields` 中其它仍等于 `written` 的字段照常还原 |
| 开启 TUN（桌面端） | 先还原系统代理再启 TUN（互斥） | 状态机保证顺序（§3.5 ④「模式互斥与切换状态机」） |
| 订阅更新失败 / 回滚失败 | 候选失败：不动；回滚复验失败：按所有权规则还原 | 见 3.5 ② 失败与回滚闭环 |

- **`--reset-proxy` 命令行**：走同一套逐字段判定；提供 `--reset-proxy --show`（只打印快照与当前值及逐字段判定结果）、`--reset-proxy --force`（需确认，打印将写入的 `original`）、`--reset-proxy --if-local-port <port>`（快照缺失时，仅当 `ProxyServer` 指向本机该端口才清空 `ProxyEnable`）。
- **原子性说明**：注册表多值写入没有事务（无法一次性写 3 个值），本设计**不依赖写入原子性**，而依赖「先落盘意图快照 + 逐字段判定」来覆盖任意中断点；快照文件 `fsync` 后才继续写注册表。

**系统代理三端字段映射（同一套 intent/written 快照 + 逐字段所有权判定）**

| 平台 | 写入方式 | 快照 `fields` | 刷新/生效 | 备注 |
| --- | --- | --- | --- | --- |
| Windows | 注册表 `HKCU\...\Internet Settings` + WinINet `InternetSetOption` | `ProxyEnable` / `ProxyServer` / `ProxyOverride` | `SETTINGS_CHANGED` + `REFRESH` | 见上文；Phase 1 实现 |
| macOS | `networksetup -setwebproxy` / `-setsecurewebproxy` / `-setsocksfirewallproxy`（按网络服务逐个） | 每个网络服务 × {HTTP、HTTPS 的 host/port、例外列表、是否启用} | 命令即时生效；同时读回 `networksetup -getwebproxy` 确认 | 多网络服务（Wi-Fi/Thunderbolt/以太网）都要快照；**需列清每个服务的原值**；Phase 2 |
| Linux | GNOME：`gsettings set org.gnome.system.proxy mode 'manual'` 等；KDE：`kwriteconfig` 的 kioslaverc；环境变量方式写入 `~/.config/environment.d/`（**只影响之后启动的进程**，默认不启用，仅提示） | gsettings 的 `mode` / `http host/port` / `https host/port` / `ignore-hosts` 等键（每键一行） | 命令即时生效；回读确认 | **按桌面环境尽力而为**，不保证所有应用生效；未知桌面环境时只提示不改；Phase 2 |

- **跨平台语义一致**：无论哪端，写入前先落盘 `phase=intent` 快照（`fields` + `original` + `written` + 实际端口），回读确认后 `phase=written`；恢复不看 phase、逐字段比对（==原值不动 / ==写入值还原 / 其它值保留用户修改）；`--reset-proxy` 三端同命令语义。**macOS/Linux 上任何一步命令失败**，按逐字段判定把已改的字段回滚，不影响其余字段。

**TUN 模式（五端通用控制器 + 每端特权桥接）**

| 平台 | 内核 TUN 入口 | 提权/托管方式 | 状态与语义 |
| --- | --- | --- | --- |
| Windows | mihomo `tun`（Wintun 驱动，使用**官方签名 `wintun.dll`**；来源与许可见 五·合规） | 安装一次 **Windows 服务**（LocalSystem）；UI 经**命名管道（ACL 限定当前用户 SID）**请求 启/停 TUN、读状态、取日志路径；服务本身不解析配置 | 服务隐藏、仅暴露最小 IPC；不通过服务做「改配置」类操作 |
| macOS | mihomo `tun`（`utun`） | **特权 helper**（`SMAppService` 注册 + 开机常驻；helper 只做启停/状态，接口走签名校验的 XPC/Unix socket） | helper 与 App 用代码签名要求互相校验（`SecRequirement`） |
| Linux | mihomo `tun` 或 `tproxy` | 两种可选：① systemd 服务（root）经 D-Bus/polkit 暴露最小接口；② 给二进制 `CAP_NET_ADMIN` + `AmbientCapabilities`（User=自己的用户） | Phase 2 先做 ②（更轻），① 作为发行版兼容备选 |
| Android | `VpnService` 建立隧道 → 把 `tunFd` 传给 `libmihomo`（mihomo 支持从已有 fd 接管 TUN，具体 API 以 mihomo Android 构建能力为准，列为待核验） | 系统授权（首次弹授权框）；**`VpnService.protect(fd)` 保护内核自身出站 socket，防回环** | 唯一接管方式；无系统代理模式 |
| iOS | `NEPacketTunnelProvider` 建立隧道，同进程内的 `Mihomo.xcframework` 使用该隧道 | 系统授权 + 用户手动允许 VPN 配置；Extension 由系统按需拉起/回收 | 唯一接管方式；内存严控（§3.5 ⑥） |

**模式互斥与切换状态机（TUN ↔ 系统代理）**

```
模式枚举：Direct（直连）｜ SystemProxy｜ TUN
不变量：SystemProxy 与 TUN 不得同时生效（TUN 生效时不写系统代理；系统代理生效时 TUN 关闭）

切换请求（A→B）：
  1. 若 A == SystemProxy：按所有权规则还原系统代理 → 复核已还原
  2. 若 A == TUN：请求特权层关闭 TUN → 复核内核 tun 已关闭（或接口已释放）
  3. 设置 state.mode = B（持久化意图）
  4. 若 B == SystemProxy：写入（分阶段快照）→ 复核生效
     若 B == TUN：请求特权层开启 TUN → 复核接口存在且内核报 tun 已启动 → 复核路由/出口
     若 B == Direct：仅停，不写
  5. 任一步失败 → 回到 A（或 Direct），按所有权规则处理残留，报错；若 A 已无法恢复 → 进 Direct 并还原系统代理

异常路径：
  · 应用在切换中途被强杀：启动时按「当前 mode 意图 + 系统代理快照逐字段判定 + TUN 接口是否存在」三处事实收敛；
    收敛原则：宁回 Direct，也不留下「半开的系统代理」。
  · TUN 被外部（其他 VPN 应用）抢占：检测到后置为 TUN 失败 → 回 Direct 并提示；不自动重开。
```

- **`--reset-proxy` 命令行**与模式枚举、状态机规则一起构成「不会留下半开代理」的三道防线。

**其余系统集成（三端桌面 + 两端移动）**

- **托盘 / 状态栏**：桌面 `tray-icon` —— 左键唤起主窗（按需拉起 WebView）；右键：代理模式（直连 / 系统代理 / TUN）、当前订阅、主策略组快速切节点、全局延迟测试、退出。移动端：Android 前台常驻通知（含断开按钮）+ 快捷磁贴（Tile）；iOS 由系统显示 VPN 图标（Extension 不可显示自定义托盘）。
- **开机自启**：Windows 注册表 `Run`（TUN 提权服务独立为系统服务自启）；macOS LaunchAgent + SMAppService 注册；Linux systemd user unit；Android 不在开机自启（依赖系统 VPN 配置）；iOS 用系统 VPN 配置（按需连接）。
- **全局热键**（桌面，可选）：切节点、切代理模式。
- **端口冲突探测**：启动时检测候选端口占用；冲突则换端口，并在渲染配置与写入系统代理时**统一使用最终端口**（移动端 §3.3 的 `VpnService`/NE 不占本地端口，仍为本地内核 API 分配端口）。

#### ⑤ 可观测性模块

- 流量曲线（`/traffic` 上下行 bps，60s / 5min 两档窗口，环形缓冲）。
- 连接表（`/connections`：主机、目标 IP、规则、链路、上传/下载、时长、可单条断开）。
- 日志面板（级别过滤、关键词、导出；**写入前已 mask** URL query、secret）。
- 延迟/可用性：批量测速结果着色，策略组自动测速，测速 URL 可配。
- DNS 诊断（Phase 2，可选）：`GET /dns/query` + 规则/nameserver 展示，辅助判断泄漏。
- 匿名本地统计（可关闭）：今日流量累计。
- **诊断包导出（默认「脱敏包」，白名单制 + 字段级校验）**：
  - **默认不包含** `source.*` / `final.yaml` / 运行时配置原文；日志仅以脱敏形式收录（最近 N 行）。
  - **保留项**：应用与内核版本、平台、当前模式、G1–G4 gate 结果、last_good 摘要（**版本号 + 哈希值允许原样出现**）、策略组结构、规则数、订阅流量/到期（数值）、**经过脱敏的**日志（最近 N 行）、节点**名称（可截断）+ 类型 + 非敏感参数**（如 `udp` / `tfo` / `sni` 域名）。
  - **脱敏规则**：先解析成结构化对象，再按**字段白名单重建**输出（绝不拼接原始文本）；凭据字段 `password` / `uuid` / `private-key` / `pre-shared-key` / `public-key` / `short-id` / `secret` / `token` / `auth` / `Authorization` / `Cookie` 一律替换为 `<redacted len=N>`；节点 `server` / `servername` 替换为 `<host:hash8>`；**订阅 URL 整条替换为 `<subscription#id>`**（含 query 中的 token）；`Subscription-Userinfo` 仅保留数值。base64 内嵌内容**先解码再按同规则脱敏**，无法解码则整块丢弃。
  - **合法占位符（白名单，自检时视为已脱敏）**：字段级 `^<redacted len=\d+>$`、`^<host:[0-9a-f]{8}>$`、`^<subscription#\d+>$`、`^<truncated:\d+>$`；**整行级** `^<redacted:log len=\d+ sha256:[0-9a-f]{8}>$`；**显式允许原样输出的哈希字段**：`source_sha256` / `final_sha256` / `kernel_sha256` / `version`。
  - **自检按字段校验实际值（不再跑整包通用正则）**：遍历输出对象——键属于凭据集合 → 值必须匹配上述合法占位符；键属于主机类 → 必须匹配 `<host:…>`；订阅 URL 字段 → 必须匹配 `<subscription#…>`；不满足即拒绝导出，并报告命中的**字段路径**（如 `profiles[0].nodes[3].password`）。哈希/节点名等高熵值在允许字段内不做拦截。
  - **日志（自由文本）不做「正则匹配键名 + 局部替换」**——那会只吞掉 `password:` 而把后面的值留在原地。改为两条硬规则：
    1. **能确定结构的日志行**（可解析出 `key=value` / `key: value` 字段边界的，如 mihomo 日志的 `time=… level=… msg=…` 形式）：按**完整字段值**处理——字段名属敏感集合 → 整个值替换为 `<redacted len=N>`；字段值是 URL → 用 **URL 解析器**（不是正则）剥掉 userinfo 与 query 中的 token/key/password/sign 等参数并整体替换，只保留 scheme + host 摘要；解析不出边界即转入规则 2。
    2. **无法可靠解析边界的日志行**：**整行丢弃并替换**为 `<redacted:log len=N sha256:xxxxxxxx>`（保留长度与短哈希，便于判断「是不是同一条日志」与计数），**绝不输出残缺的行内容**。
  - **删除 v0.3 中的日志示例正则**（`(password|passwd|uuid|secret|token|auth)\s*[:=]\s*(?!<redacted)`）：实测它对 `password: SAMPLE` 只匹配 `password: `、替换后 `SAMPLE` 仍留在原地；对合法的 `password: <redacted len=12>` 又会因 `\s*` 回退而误命中。
  - **整行占位符是终态**：整行完全匹配 `^<redacted:log len=\d+ sha256:[0-9a-f]{8}>$` 的日志行**直接原样返回**（不重新解析、不重算摘要），并计入自检白名单——否则再次脱敏会把它当普通文本重新生成摘要，破坏幂等。
  - **幂等性要求**：脱敏函数对同一输入再次执行必须不再产生新变化（`redact(redact(x)) == redact(x)`），且已含合法占位符（含整行占位符）的字段/行**不计入命中**。
  - **验收/单元测试样例**（`tests/fixtures/`）：
    - 样例 A（必过、0 误报）：已正确脱敏的诊断包——含 `<redacted len=12>`、`<host:1a2b3c4d>`、`<subscription#3>`、整行占位符 `<redacted:log len=19 sha256:abcd1234>`、正常 `source_sha256` 字段 → 字段级自检与整行白名单均通过、可导出；
    - 样例 B（必须拦下 / 脱净）：字段与日志中混入 `password: SAMPLE`、`uuid=11111111-2222-3333-4444-555555555555`、`?token=abc123`、`Authorization: Bearer xyz`，以及一条 `msg=` 行内含带内嵌口令的 URL（写作 `http://alice:<口令>@host/path?token=abc`，测试夹具里用一个哑值口令替代）→ 输出中**不得出现 `SAMPLE` / `abc123` / `xyz` / 该口令 / 明文 UUID**；无法解析边界的行已整行替换为 `<redacted:log len=N sha256:…>`；
    - 样例 C（幂等）：对样例 B 的输出再跑一次脱敏 → 结果**逐字节不变**（其中 `<redacted:log len=N sha256:…>` 行原样返回、摘要不被重算）、新增命中数 = 0；
    - 样例 D（伪造冒名）：`password: <redacted len=12> 但其实后面还有明文` 这类值 **不得被当作合法占位符**放过（合法占位符必须整值完全匹配锚定正则 `^…$`），整字段重新脱敏。
  - **「完整包」**：仅在用户显式勾选 + 二次确认（列出将包含的敏感项）后才生成。

#### ⑥ 移动端桥接与 iOS 内存预算治理（专项）

> 提交/验证/回滚的**责任划分与协议**见 §3.5 ② 「移动端的提交、验证与回滚协议」——**决定者是 VPN 进程（`:vpn` / Extension），不是主 App**；主 App 只写 `requests/<seq>.json` 并读 `state.json` / `results/`。

**Android（`VpnService` + `libmihomo.so`）**

- 组件：Tauri 2 Android 项目 + Kotlin 插件；`VpnService` 子类运行在 `android:process=":vpn"` 的独立进程；`libmihomo` 以 `.aar` / `jniLibs` 受管打包（`arm64-v8a` 必选，`armeabi-v7a` / `x86_64` 按需裁剪以控体积——同时注意 **Android 10+ 的 W^X 限制**：不能用「释放可执行文件再 exec」的方式跑 mihomo，只能用库）。
- 启动链路：UI 点「连接」→ `VpnService.prepare()`（首次系统弹授权）→ 启动 `:vpn` 进程 → `VpnService.Builder` 建隧道拿到 `tunFd` → 经 JNI 交给 `libmihomo`（fd 交接与是否需要 `protect` 的具体 API **待核验**，列入附录 A）→ 内核在 `:vpn` 进程内跑 → 状态经 Binder/共享文件回 UI。
- **防回环**：内核到代理节点的出站 socket 必须被 `VpnService.protect(fd)` 保护（或由内核绑定底层网络接口），否则出站流量会被自己的 TUN 再抓一次形成死循环。
- 生命周期：`:vpn` 进程被系统杀 → VPN 断开 → UI 提示断线并允许一键重连；前台服务常驻通知保活。
- 存储与 IPC：`state.json` / 版本目录 / `requests/` / `results/` 放 App 私有目录；UI（主进程）与 `:vpn` 用 Binder（AIDL/Messenger）或**带文件锁的共享文件**通信；**不依赖 WebView 存活**。
- 提交/回滚：`:vpn` 进程读 `requests/<seq>.json` → 实测 → 自己写 `state.json` 与 `results/`（§3.5 ② 协议）；主 App 被回收不影响。

**iOS（`NEPacketTunnelProvider` + `Mihomo.xcframework`）**

- 组件：Tauri 2 iOS 主 App + Swift 插件；**NE Extension（Packet Tunnel Provider）** 是独立进程；`Mihomo.xcframework` 链接进 Extension。**iOS 不允许外部子进程，也不允许 fork/exec 自带可执行文件** → 只能进程内。
- 通信：主 App ↔ Extension 走 **App Groups 共享容器**（文件 + 共享偏好）传递 `state.json`、版本目录、`requests/`、`results/` 与启停指令；用 Darwin 通知或本机 socket 做「有变更」的唤醒；**共享文件的并发读写按 Apple 对共享容器的要求做协调（如 `NSFileCoordinator` / 文件锁）**——这是 §3.5 ② 协议里「文件锁 + 单调 seq」在 iOS 上的落地方式。
- 数据根：**两个进程必须看到同一个容器路径** → `profiles/`、`versions/`、`state.json`、`requests/`、`results/` 全部放 App Group 容器；Extension 的 `-d` 等价物指向容器内目录。
- **数据面（关键待验证点）**：`NEPacketTunnelProvider` 只给 **`packetFlow`（`readPackets` / `writePackets` 的包级接口）**，**不给 utun 的文件描述符**；而 mihomo 的 `tun` 入站通常需要一张系统虚拟网卡。因此 iOS 上必须有「`packetFlow` ↔ mihomo」的对接方案——可行方向包括：自建用户态 TUN（user-space netstack / gVisor 风格的 packet 泵）把 `packetFlow` 的包喂给 mihomo；或改走 mihomo 的 **mixed/本地回环端口 + `setTunnelNetworkSettings` 的路由**（把流量导到本地代理端口，由 `packetFlow` 承担包收发）。**具体选型、是否需要给 mihomo 打补丁、内存与 CPU 代价均为 Phase 4 前置 spike，列入附录 A 待核验**。
- **内存预算治理（项目预算，口径见 §1.3；目标值、全部待实测）**：

| 手段 | 做法 | 目的 |
| --- | --- | --- |
| Go 运行时内存上限 | 启动时设 `GOMEMLIMIT`（起步值如 20–28 MiB，按实测调）并调 `GOGC`（如 25–50）——**注意 `GOMEMLIMIT` 是软限制**（不阻止分配超限，只让 GC 更积极回收），必须配合下面的硬性限流一起用 | 降低 Go 堆峰值 |
| 禁用全量地理库 | **不使用** GeoIP/GeoSite 全量库常驻；默认改用**按需轻量 `rule-set`**（仅加载必要分类、限制 `rule-providers` 数量与条目规模） | 全量地理库是 iOS 内存第一杀手（几十 MB） |
| 连接 / 日志内存 | 连接历史与日志只保留**环形缓冲**（连接 ≤ 100 条、日志 ≤ 200 行）；Extension 默认不订阅 `/connections` 流，按需查询；关掉高开销项（如进程名匹配、sniffer 在移动端默认关） | 压低常驻与峰值 |
| 并发与缓存 | 测速**单并发**且只在用户主动触发时做；DNS cache / fake-ip 表设上限 | 避免峰值抖动 |
| 职责与内存分离 | **渲染/覆写/脚本/合并全在主 App 进程做**；Extension 只读最终的 `final.yaml` 与 `state.json`，不做渲染 | 把重活移出 Extension |
| 实测门槛 | 以**整个 Extension 进程**的 `phys_footprint` 记空载 / 10 连接 / 100 连接 / 持续 10 分钟峰值（机型 + iOS 版本必填）；**项目验收线：≤ 45 MB（目标 ≤ 35 MB）** | 可量化门禁 |

- **失败恢复**：Extension 被杀（Jetsam 或系统回收）→ 系统 VPN 掉线；下次拉起时按 §3.5 ② 的冷启动规则：有未决请求就验证完，否则 `active != last_good` 时回到 `last_good`；主 App 另提供「回退到上一可用版本」入口。
- iOS **没有系统代理 API**：桌面三端的系统代理快照逻辑在 iOS 不适用，`Mode` 枚举在 iOS 只有 `Direct` / `TUN(VPN)`。

**两端共同约定**

- 移动端不依赖 WebView 常驻：UI 退后台可被系统回收，代理留在 VPN 进程 / Extension。
- **主 App 只做「准备 + 提交请求 + 读结果」；VPN 进程是唯一的验证/提交/回滚执行者**（§3.5 ②）——这条界线在实现时不允许越过（主 App 不得直接改 `state.json`）。
- 移动端 `KernelAdapter` 的 API 通道为**进程内调用**（主 App 渲染与版本管理；VPN 进程内只有内核与最小控制面）——若某平台实现必须走本机回环端口，则沿用「127.0.0.1 + 随机端口 + 一次性 secret」；两者在 Phase 3 前定稿（附录 A）。
- 移动端**不写系统代理**（无此 API），模式枚举退化为 `Direct` / `TUN`。

---

## 四、工程目录规划与分阶段 Roadmap

### 4.1 目录规划（Rust Workspace + Tauri 2 壳；规划态，Phase 1 起逐步填充）

```
aether-clash/
├─ README.md
├─ LICENSE                             # 整体 GPL-3.0（与 mihomo 兼容；见 五·合规）
├─ THIRD-PARTY-NOTICES.md              # mihomo / 规则数据等第三方版权、许可与源码地址
├─ docs/
│  ├─ architecture-proposal.md         # 本文档
│  ├─ config-schema.md                 # （Phase 1）内部配置结构
│  ├─ benchmarks.md                    # 各端资源实测 vs §1.3 预算
│  ├─ troubleshooting.md               # （Phase 2）排障手册
│  └─ release.md                       # （Phase 2）分发 / 签名 / 公证 / 更新流程
├─ crates/
│  ├─ aether-core/                     # ★ 五端共享核心（Rust 库，不含 UI）
│  │  └─ src/
│  │     ├─ profile/   # fetch（唯一入口）· store（版本目录 + state.json）· commit（串行锁 + UpdateState）· render（覆写链）
│  │     ├─ kernel/    # KernelAdapter trait · MihomoAdapter · manager（状态机 + gate + 回滚）· staging（桌面端镜像验证）
│  │     ├─ api/       # 内核 API Client：桌面 REST/WS；移动端进程内通道（同一 trait）
│  │     ├─ state/     # state.json 原子读写 · 启动一致性恢复 · 系统代理快照与逐字段判定
│  │     ├─ mode/      # 模式枚举（Direct / SystemProxy / TUN）与互斥切换状态机
│  │     ├─ obs/       # 流量/连接/日志环形缓冲 · 脱敏 · 诊断包
│  │     ├─ mem/       # Memory Governor（缓冲上限 / 并发限流 / 分端预算参数）
│  │     └─ net/       # 订阅 / 更新源 HTTPS 拉取、SHA256 校验
│  ├─ aether-sys/                      # 平台桥接 trait 与各端实现
│  │  ├─ windows/      # 注册表 + WinINet · TUN 服务端（Named Pipe）· Run 自启 · 托盘辅助
│  │  ├─ macos/        # networksetup / SystemConfiguration · utun · SMAppService helper
│  │  ├─ linux/        # gsettings / kioslaverc · tun / tproxy · systemd 或 CAP_NET_ADMIN
│  │  ├─ android/      # JNI 绑定：VpnService 控制、tunFd 传递、protect()
│  │  └─ ios/          # Swift FFI 绑定：NEPacketTunnelProvider、App Group 读写
│  └─ aether-cli/                      # （Phase 1 后段）无 UI 命令行（--reset-proxy / --version / --diagnose 等）
├─ apps/
│  ├─ desktop/                         # Tauri 2 桌面壳（Win / macOS / Linux）
│  │  ├─ src-tauri/    # 托盘 · 窗口生命周期（关窗销毁 WebView）· IPC command · 首次运行引导
│  │  └─ src/          # 前端 Svelte 5 + Vite + TS（已定，§6.1）
│  ├─ android/                         # Tauri 2 Android 工程 + Kotlin 插件（:vpn 进程）+ jniLibs/libmihomo
│  └─ ios/                             # Tauri 2 iOS 工程 + Swift 插件 + Mihomo.xcframework + NE Extension target
├─ resources/
│  ├─ cores.lock.json                  # 内核版本锁：版本号 + 各端产物 SHA256
│  ├─ rule-templates/                  # 默认规则骨架（本地 file；优先轻量 rule-set）
│  └─ dns-templates/
├─ scripts/
│  ├─ fetch-core.{ps1,sh}              # 按 cores.lock.json 拉桌面内核并校验
│  ├─ build-core-android.sh            # 构建 libmihomo.so / .aar
│  ├─ build-core-ios.sh                # 构建 Mihomo.xcframework
│  └─ verify-core.*
├─ tests/
│  ├─ fixtures/                        # 脱敏订阅样本 · 诊断包正反样例 · 快照样例
│  └─ e2e/                             # 桌面 e2e（含强杀/中断注入）
└─ .github/workflows/                  # 五端构建矩阵 · 体积门禁 · 发布与校验和
```

### 4.2 分阶段 Roadmap（Phase 1 → 4 递进，**不五端同时开工**）

#### Phase 0 — 方案评估（已完成）

- [x] 开源生态调研与 v0.5 可靠性设计（四轮评审通过）
- [x] v1.0 轻量全平台通用开源客户端方案（本文档）
- [x] v1.1 定向修订（iOS 分发渠道的真实门槛、移动端提交/回滚协议、统一轻量预算口径与测量方法、Windows 服务验收拆分）
- [x] 用户确认 §6「最终确认清单」全部 4 项（1A / 2A / 3A / 命名 `Aether Clash`）→ **Phase 0 结束，进入 Phase 1**
- [x] **M1.1**：更名 `aether-clash` + Rust Workspace / Tauri 2 / Svelte 5 工程初始化 + `aether-core` 三不变量模块（版本存储与单指针恢复、双状态机、脱敏引擎）+ 关窗销毁 WebView 托盘壳 + 单元测试（已审查并打包）
- [x] **M1.2 + M1.3（Pass A）**：订阅拉取/版本隔离渲染/staging 白名单 diff、mihomo sidecar 托管与 G1–G5 门禁回滚、External Controller 客户端、Windows 系统代理（分阶段快照 + 逐字段所有权恢复）、Windows TUN 提权服务（`aether-service` + Named Pipe）、开机自启、WinHTTP 下载、全量 IPC 命令与托盘模式菜单
- [ ] **M1.4（Pass B）**：Svelte 5 通用开箱界面 + 轻量预算实测

#### Phase 1 — Windows MVP（目标：日常可用的轻量 Windows 客户端，系统代理 + TUN 双模式）

**Phase 1 拆成 4 个可独立编译/测试/审查的里程碑**：

| 里程碑 | 内容 | 状态 |
| --- | --- | --- |
| **M1.1** | 更名 `aether-clash` + Rust Workspace / Tauri 2 / Svelte 5 工程初始化 + `aether-core` 三不变量模块（版本存储与单指针恢复、双状态机、脱敏引擎）+ 关窗销毁 WebView 托盘壳 + 单元测试 | ✅ 已通过审查并打包（`publish/AetherClash.exe` 5.04 MB） |
| **M1.2** | 订阅下载/版本隔离覆写（`profile/{fetch,manager,render,staging}`）+ mihomo sidecar 托管（`kernel.rs`）+ staging 镜像预验证 + G1–G5 门禁与回滚 + External Controller 客户端（`controller.rs`，纯 std HTTP/WS） | ✅ 已落盘（Pass A） |
| **M1.3** | Windows 系统代理（`proxy_policy.rs` 分阶段快照 + 逐字段所有权恢复 + 注册表/WinINet 桥接）+ Windows TUN 提权服务（`crates/aether-service` + 受保护 Named Pipe）+ 开机自启（`autostart.rs`）+ WinHTTP 订阅下载（`http_get.rs`） | ✅ 已落盘（Pass A） |
| M1.4 | Svelte 5 通用开箱界面（订阅导入 / 节点切换 / 测速 / 双模式 / 实时监控 / 脱敏诊断）+ 轻量预算实测 | 待办（Pass B） |

以下 1–8 为 Phase 1 的完整工作项（跨里程碑），验收标准按整体执行：

1. Workspace 骨架：`aether-core` / `aether-sys/windows` / `aether-cli` / `apps/desktop`（Tauri 2）；`LICENSE`（GPL-3.0）、`THIRD-PARTY-NOTICES.md`、CI 体积门禁。
2. `scripts/fetch-core.*` + `cores.lock.json`：按版本 + SHA256 拉 `mihomo.exe` 到数据目录 `cores/<ver>/`。
3. Profile 管线（通用开箱）：粘贴订阅/本地文件/URI → 格式识别 → 不可变版本目录 `versions/vNNN/`（tmp→fsync→rename）→ 渲染 `proxy-providers: type: file` 与本地 `rule-providers`（path 相对数据根）→ `mihomo -t -d <数据根>`（G1）。
4. Kernel Manager + 可靠性（v0.5 全部保留）：数据根 = `-d`、端口决策、一次性 secret（用户级 ACL + 启动清理）、**状态机（含 `Verifying`）+ 提交串行锁** → **staging 镜像验证（G2–G4）→ `state.json` `{active,last_good}` 原子切换 → 主内核复验 → G5 → 失败/回滚闭环 + 启动一致性恢复**。
5. 系统代理（Windows）：注册表 + WinINet + **分阶段快照 + 逐字段所有权恢复** + `--reset-proxy`。
6. **TUN + 提权服务（Phase 1 就做）**：Windows Service（LocalSystem）+ 命名管道（ACL 限当前用户 SID），仅暴露 启/停/状态；`tun` 配置（`auto-route`、`dns-hijack`、stack 选择、`route-exclude-address`）；**`Direct / SystemProxy / TUN` 模式互斥状态机**（含切换中断的三处事实收敛）。
7. **关窗即销毁 WebView 的常驻架构 + 轻量前端**：托盘常驻（Rust + 内核），关窗销毁 webview，开窗 hydrate 秒开；前端选型按 §6.1 定稿。
8. 通用客户端基础 UI：首页（状态/订阅流量/模式开关/流量曲线/`UpdateState`）、节点与策略组、预设分流模式、一键诊断、脱敏诊断包、设置（端口、测速 URL、退出行为、开机自启）。

**Phase 1 验收标准（需全部满足）**：
- 双击启动 → 粘贴订阅 → 选节点 → 开系统代理或 TUN → 能访问外网；两种模式可来回切换且不并存；
- 关窗后 WebView2 **进程树**已退出（任务管理器/进程枚举验证，含 browser/renderer/GPU/utility）；托盘常驻；重开窗口 ≤ 1 s 且状态完整；
- 端口 7890 被占 → 自动换端口且系统代理写入**实际端口**；
- 可靠性全套通过：staging 镜像校验（provider 路径一字不改）、`state.json` 中断恢复、G5 写失败回滚、`intent` 快照强杀恢复、用户手动改代理单字段不被覆盖、同内容跳过不以 source 哈希为唯一判据；
- **TUN 服务验收拆成三段**：① **安装与卸载需要管理员授权（UAC 一次）**——由安装器/设置页显式触发，卸载同样需要管理员；② **安装完成后，普通用户**经受保护 Named Pipe（ACL 限定当前用户 SID）**切换 TUN 不再弹 UAC**；③ 服务启动失败或 TUN 切换失败 → 模式状态机**回到切换前模式**（`Direct` 或 `SystemProxy`），若切前是 `SystemProxy` 则按所有权规则恢复系统代理，向用户提示原因；服务未安装/被停时 TUN 选项置灰并给「重新安装服务（需管理员）」入口；TUN 被外部 VPN 抢占 → 回 `Direct` 并提示；
- 日志脱敏样例 A–D 通过；
- **§1.3 预算实测并写入 `docs/benchmarks.md`**（口径按 §1.3「测量口径」）：安装包 ≤ 15 MB（含内核 ≤ 40 MB）；**关窗后分别记录** 托盘进程 ≤ 10 MB、内核空载 ≤ 40 MB、TUN 服务进程、以及残留 WebView2 进程（应为 0）；**冷启动记两个数**——首次（含首次创建 WebView）≤ 2 s、之后 ≤ 1.5 s；空闲 CPU ≤ 0.3%；**任一项超标必须给出结论（优化或修订预算并说明）**。

#### Phase 2 — 桌面三端 + 通用客户端完整体验 + 开源发布

1. **macOS**：`aether-sys/macos`（networksetup/SystemConfiguration 系统代理 + 快照逐字段恢复；`SMAppService` helper + `utun` TUN；staging 镜像验证沿用）；DMG 打包 + Developer ID 签名 + 公证。
2. **Linux**：`aether-sys/linux`（GNOME gsettings / KDE kioslaverc 系统代理 + 快照；tun/tproxy + systemd 服务或 `CAP_NET_ADMIN`；**允许「无 UI 常驻、systemd 用户服务跑内核」的备选形态**）；AppImage + deb。
3. **完整体验**：覆写链（`override.yaml` 深合并 + UI 片段 + diff）、沙箱脚本覆写（`rquickjs`）、批量/定时测速、连接表与日志面板、订阅自动更新（带 ETag、失败不动 `state.json`）、多 Profile、开机自启、全局热键、DNS 诊断。
4. **内核更新器**：版本检查 → 下载 → SHA256 校验 → 校验失败拒绝切换 → 保留上一版本；**不静默更新**（用户确认）。
5. **开源发布流水线**：GitHub Actions 五端构建矩阵（先启用桌面三端）→ 产物签名 / 公证 → 生成 `SHA256SUMS` → 发布 Release；`docs/release.md` 记录可复现构建步骤。
6. 多订阅聚合（Operator 思路：过滤/改名/去重/合并）。

**验收**：macOS / Linux 各自过「安装 → 导入订阅 → 系统代理 / TUN 切换 → 强杀恢复 → 摸清预算」同一套验收；三端产物可从源码复现构建。

#### Phase 3 — Android 端（`VpnService` + `libmihomo.so`）

1. `scripts/build-core-android.sh`：构建 `libmihomo.so`（arm64-v8a 必选，按体积预算决定是否带 armeabi-v7a / x86_64）→ `.aar` / `jniLibs`。
2. `apps/android`（Tauri 2）+ Kotlin 插件：`VpnService`（`:vpn` 独立进程）、`VpnService.Builder` → `tunFd` → `libmihomo`、**`protect()` 防回环**、前台服务通知、快捷磁贴。
3. **移动端提交/验证/回滚协议（§3.5 ② 落地）**：`requests/<seq>.json`（主 App 写）→ `:vpn` 进程验证并**自己写 `state.json`（G5）与 `results/`**，失败自己回滚 `last_good`；文件锁 + 单调 `seq`；**三个必测场景**：(a) 主 App 在验证途中被回收 → VPN 进程照常完成提交或回滚；(b) VPN 进程在写确认前被杀/重启 → 启动发现未决请求继续验证或回滚；(c) 旧请求迟到 → `seq <= state.seq` 被忽略。
4. 移动端 UI（响应式同一套前端代码）：连接开关、订阅、节点/策略组、流量、诊断；**UI 退后台不保活**（代理在 `:vpn` 进程），主 App 只提交请求、只读结果。
5. 分发：APK（GitHub Release，签名 + `SHA256SUMS`）；是否提供 AAB 按需。
6. 内存目标：`:vpn` 进程 ≤ 80 MB（`dumpsys meminfo` PSS 实测写入 benchmarks）；W^X / 厂商 ROM 后台限制的兼容性说明写入排障手册。

#### Phase 4 — iOS 端（`NEPacketTunnelProvider` + `Mihomo.xcframework`）+ 可选扩展

1. **前置 spike（先做，失败就不进入实现）**：验证 `NEPacketTunnelProvider.packetFlow` 与 mihomo 的数据面方案（§3.5 ⑥「数据面」）——用户态 TUN/packet 泵 vs 本地回环端口 + 路由；评估是否需要给 mihomo 打补丁、CPU/内存代价。**这是 Phase 4 的 go / no-go 门槛。**
2. `scripts/build-core-ios.sh`：构建 `Mihomo.xcframework`（静态库形态优先以减体积）→ 链接进 NE Extension target。
3. `apps/ios`（Tauri 2）+ Swift 插件：主 App（UI + 渲染 + 版本管理 + 写 `requests/<seq>.json`）+ NE Extension（**唯一**的验证/提交/回滚执行者，只读 `final.yaml` / `state.json` 与 `requests/`）；App Groups 共享容器（**`NSFileCoordinator`/文件锁协调读写**）+ Darwin 通知；`NEVPNManager` 安装与启停 VPN 配置。
4. **内存预算专项**（§3.5 ⑥，项目预算）：`GOMEMLIMIT`（软限制）/`GOGC`、禁用全量地理库改轻量 rule-set、环形缓冲上限、单并发测速、职责分离；`docs/benchmarks.md` 记录**整个 Extension 进程** `phys_footprint` 的峰值（机型 + iOS 版本必填），**验收线 ≤ 45 MB（目标 ≤ 35 MB）**。
5. 自动回退与 §3.5 ② 移动端协议在 iOS 落地：Extension 被杀/重启 → 有未决请求就继续验证，否则 `active != last_good` 回到 `last_good`；主 App 提供「回退上一可用版本」；三个必测场景同 Phase 3。
6. **分发（默认不走 App Store；渠道条件见 §五·合规 C）**：Ad Hoc IPA（仅已注册设备）+ TestFlight（**外部测试首构建需 Beta 审核**、需组织账号与 5.4 数据披露）+ 源码自编译；下载页写清门槛与 GPL-3.0 义务。**不承诺普通用户一键安装。**
7. 可选 `SingBoxAdapter`（JSON 渲染 + Clash API 兼容端口 + 配置版本适配；注意其 GPL-3.0-or-later 与名称使用限制）。

---

## 五、关键技术难点、风险与合规提示

| # | 风险 / 难点 | 后果 | 缓解措施 |
| --- | --- | --- | --- |
| 1 | **异常退出后系统代理未还原**（强杀、断电、重启；桌面三端） | 浏览器断网，用户以为软件坏了 | 写前落盘**意图快照**（`phase=intent` + `fields` + `original` + `written` + 实际端口；tmp→fsync→rename），逐字段写完并回读后才更新为 `phase=written`；**恢复判定不看 phase**，对 `fields` 逐字段比对当前值：==原值→不动、==写入值→记入「待还原」、其它值→记入「被接管」并**保留用户修改**；然后只写回「待还原」的字段、刷新（WinINet `SETTINGS_CHANGED`+`REFRESH` / macOS 命令即时生效 / Linux gsettings 即时生效）、清快照。因此**「已写入、`phase=written` 未落盘就被强杀」也能恢复**；`fields` 之外（如 Windows `AutoConfigURL`）永不触碰；快照缺失/损坏→不写系统设置（仅当目标值指向本机端口时提示一键清理）；`--reset-proxy --show/--force/--if-local-port` 三端同语义；绕过项始终含回环与本机网段；**三端字段映射**见 §3.5 ④；验收用例含「写入窗口内强杀」「用户事后只改其中一个字段」；**移动端不适用（无系统代理 API）** |
| 2 | **TUN 权限与循环路由（五端）** | 每次 UAC/授权弹窗；内核自身出站被 TUN 再捕获形成回环；TUN 与系统代理同时开着 | 权限外置：Windows 服务（LocalSystem + 命名管道 ACL）/ macOS `SMAppService` helper / Linux systemd 服务或 `CAP_NET_ADMIN` / Android `VpnService` / iOS NE Extension；内核配置显式 `auto-detect-interface` + `route-exclude-address`；Android 必须 `VpnService.protect(fd)` 或内核绑定底层接口；`strict-route` 谨慎开启；**`Direct / SystemProxy / TUN` 互斥状态机**（§3.5 ④）：切 TUN 前先还原系统代理，切换中断按「意图 + 快照逐字段 + TUN 接口是否存在」三处事实收敛，**宁回 Direct 不留半开代理**；TUN 被其他 VPN 抢占 → 回 Direct 并提示 |
| 3 | **DNS 泄漏** | 真实访问的域名仍走系统 DNS → 被污染/暴露 | 明确预期：**系统代理模式下 DNS 泄漏无法避免**（应用直接向系统 DNS 查询），只能靠浏览器 DoH 改善；**TUN + `dns-hijack` + fake-ip 能大幅收敛，但不是绝对保证**——mihomo 官方文档列明 `dns-hijack` 在 Windows / macOS 等平台存在限制（如部分应用绕过、系统级 DoH/DoT、已有加密 DNS 配置、UWP 网络隔离等），sing-box 同样有平台差异。措施：关闭系统 DoH 自动升级、`auto-route` 配合、必要的 `route-exclude-address` 审查、`dns.listen` + `/dns/query` 自检、用第三方 DNS 泄漏测试站点人工验证；界面在系统代理模式下给出提示；文档写清两种模式的差异，**不承诺「零泄漏」** |
| 4 | **机场订阅格式碎片化** | 解析失败、节点名乱码、参数丢失（`insecure`、`sni`、`alpn`、`flow`、`pbk`、`sid`） | 首选让 mihomo 的 `proxy-providers` 原生解析，不自写解析器；必须自解析/转换时用严格白名单字段 + 原始行保留 + 确定性输出（同输入必同输出）；用 `tests/fixtures/` 存脱敏样本做回归（SS SIP002、旧式 ss://、vmess base64 JSON、vless reality、hysteria2、tuic、含中文需 percent-encoding 的节点名、YAML 锚点/合并键） |
| 5 | **静态校验通过但订阅初始化/切换失败** | `-t` 返回 0 却「零节点」；或切换/回滚后仍不可用 → 系统代理指向死端口 | 不把 `-t` 当可用判据：状态机新增 **`Verifying`**（`/version` 应答 ≠ Running），**只有 `Running` 且 `last_good` 有效才允许开系统代理**；候选先在**隔离 staging 内核**（独立 `-d` + staging 运行配置）过 G2/G3/G4，切换后对**主内核再跑一遍**；**单指针 `state.json` = `{active, last_good}`**：切换写 `{新, 旧}`、G5 再写 `{新, 新}`，任意时刻强杀只留两种合法组合之一；**`active != last_good` 由启动一致性恢复收敛到 `last_good`**；G2 重试耗尽、G3 空、G4 不通、**G5 写盘失败（含回滚也写不进 → 内存态 Failed，磁盘保持 `active != last_good`，重启后自动落回旧版）**、**无可用历史版本（state 与 state.bak 均不可解析或目录/哈希不符）** 各有分支：回滚 → 重载 → **重新验证** → 仍失败则 `Failed` + 按所有权规则还原系统代理 + 报失败阶段；首次失败不动系统代理 |
| 6 | **订阅更新竞态与回滚缺数据**（内核监听文件、路径允许目录、端口冲突、并发刷新） | 未校验的新订阅被内核提前加载；staging 起不来（路径被拒/端口被占）；回滚只剩哈希、旧内容已丢；并发刷新互相覆盖 | **应用层是订阅唯一下载方**；每次下载写入**新的不可变版本目录** `versions/vNNN/`（tmp→fsync→rename），**生效文件永不原地覆盖**——v1.19.35 的 `Fetcher.startPullLoop()` 对 `type: file` 建监听，原地改写会让未校验内容提前进内核；**主内核 `-d` = 数据根**，provider path 写相对路径 `./profiles/…`，确保落在 mihomo 允许目录内；**staging 另建 `runtime/staging-<id>/` 主目录 + 独立 staging 运行配置**：**按候选相对路径镜像**候选 source 与全部本地 `rule-providers` 文件并逐个校验 SHA256（配置里的 provider 路径一字不改，靠镜像让相对路径在 staging 的 `-d` 下解析到同一内容）、**所有监听端口重新申请**（含 controller 与 dns.listen）、tun 强制 false、secret 独立，再用**白名单结构化 diff** 证明「除端口/控制器/运行期路径/日志外与候选 final 完全一致」（白名单**不含** provider 路径改写），不符即中止；G1 用 `-t -d <数据根>`，staging 也先过 `-t -d staging-<id>`；通过后**原子写 `state.json`** 再重载主内核复验；**保留上一份完整版本目录（含 source 原文）**；`last_good` 版本永不自动清理；手动刷新 / 定时刷新 / 改覆写 / 切 Profile 共用**一把串行提交锁**；**跳过切换需致命严条件**：订阅内容 + 覆写 + UI 选项 + 模板版本 + 端口等渲染输入全部未变（等价于 `final.yaml` 字节相同），**只看 source 哈希不算** |
| 7 | **杀软误报**（Rust 程序 + 内核 sidecar + TUN 驱动 + 改写系统代理 = 典型可疑行为） | Defender / 国产杀软拦截或删除 | 内核与自身二进制代码签名（Azure Trusted Signing / EV 证书）；不使用加壳/混淆；启动时 SHA256 自检并在界面显示内核来源与校验结果；不静默改代理（界面明确显示当前模式）；公开源码可审计；向 Microsoft 提交误报（WDSI） |
| 8 | **内核二进制完整性** | 下载被替换/投毒 | 拉取脚本固定版本号 + 官方 Release 的 SHA256（写入仓库锁定文件）；校验失败中止；运行时可选二次校验；不做静默自动更新；`proxy-providers` 与脚本覆写不执行任意本机命令 |
| 9 | **外部控制端口与密钥暴露** | 本机任意程序可控制你的代理（含 `PUT /configs` 重载） | 绑定 `127.0.0.1` + 每次启动随机 controller 端口 + 一次性随机 `secret`；secret 不入日志、不进诊断包、不持久化；运行时配置文件放数据根下的 `runtime\<sessionId>\`（Windows `%LOCALAPPDATA%\<app>\`；macOS `~/Library/Application Support/<app>/`；Linux `~/.local/share/<app>/`；Android/iOS 为 App 私有目录 / App Group 容器），**Windows 用户级 DACL（仅当前用户 SID + SYSTEM，禁用继承）/ Unix 0600**；**不通过命令行参数传 secret**（进程列表可见）；**每次启动清理 `runtime/` 下上次会话残留文件**（secret 每次会话重新生成，残留文件无恢复价值）；诊断包二次扫描确认无 secret |
| 10 | **覆写脚本沙箱逃逸** | 恶意/有 bug 的脚本读写文件 | 用无 IO 的 JS 运行时（如 `rquickjs`），仅注入纯函数 + 节点/配置对象；执行超时 + 内存上限；脚本失败时回退「不应用脚本」并提示 |
| 11 | **诊断包泄漏敏感信息** | 把订阅 URL、Token、节点密码等敏感信息外发 | 默认只出「脱敏包」：**结构化重建（字段白名单）**而非字符串替换；凭据字段、`server` 地址、订阅 URL（含 query token）全部占位，base64 先解码再脱敏、不可解码整块丢弃；**自检按字段校验实际值**——凭据字段整值必须匹配锚定占位符（`^<redacted len=\d+>$` 等），哈希字段（`*_sha256`）显式允许；**不用整包通用高熵正则**（会误伤 SHA256 与已脱敏占位符）；**日志不做「匹配键名 + 局部替换」**（会把值留在原地）：可解析字段按**完整字段值**脱敏、URL 走解析器剥 userinfo/query；**解析不出边界的日志行整行替换为 `<redacted:log len=N sha256:…>`，且该整行占位符是终态（再次脱敏原样返回、不重算摘要，并纳入白名单）**；脱敏必须幂等、已含合法占位符不计命中；fixtures 覆盖「已脱敏包 0 误报」「注入明文必脱净」「幂等」「伪造冒名占位符不放行」；完整包需显式勾选 + 二次确认 |
| 12 | **GPL 合规**（mihomo 仓库标注 GPL-3.0，**具体是 only 还是 or-later 待核对**；桌面 = 独立进程，**Android/iOS = 进程内链接 → 结合作品**；Wintun 双许可） | 公开分发时违反许可证 | 见下方「开源许可、平台合规与分发」：项目整体按 GPL-3.0 开源；`LICENSE` + `THIRD-PARTY-NOTICES.md` + 分发时提供对应源码；移动端进程内链接使「整体 GPL」成为定论而非选择 |
| 13 | **Windows 现代应用不走系统代理**（部分 UWP / 商店应用需 loopback 豁免或走 WinHTTP） | 个别应用仍直连 | 文档说明预期；必要时提供 WinHTTP 设置（需管理员）；提示用户改用 TUN 模式 |
| 14 | **网站风控与使用合规** | 与项目无关，但属使用体验 | 不内置任何机场、节点、订阅；使用说明提示遵守当地法律法规与服务条款 |
| **15** | **iOS Extension 内存超限被系统杀（Jetsam）** | 连接随机断线、被系统杀 | 见 §3.5 ⑥ 内存表 + §1.3 测量口径：按**整个 Extension 进程** `phys_footprint` 记峰值，**项目验收线 ≤ 45 MB（目标 ≤ 35 MB）**；手段：`GOMEMLIMIT`（软限制）+ GC 调优、禁全量地理库改轻量 rule-set、环形缓冲上限、单并发测速、渲染外移主 App；被杀后按 §3.5 ② 冷启动规则恢复 |
| **16** | **iOS 分发渠道受限 / App Store 与 GPLv3 冲突** | 上架被拒或被下架、违 GPL、或用户根本装不上 | 默认不走 App Store；Ad Hoc（仅已注册设备）/ TestFlight（外部测试首构建需 Beta 审核、5.4 需组织账号与数据披露）/ 自编译三条渠道的真实门槛见 §五·合规 C；若坚持 App Store → 路径 ②（不链接 GPL 内核），单独立项 + 法务确认；**默认不承诺普通用户一键安装** |
| **17** | **iOS 数据面待验证**：`packetFlow`（只有包级读写）与 mihomo `tun`（需要虚拟网卡）如何对接 | Phase 4 做不出来 → iOS 端无法交付 | 列为 **Phase 4 前置 spike（go/no-go）**：用户态 TUN / packet 泵 vs 本地回环端口 + 路由；评估是否需给 mihomo 打补丁及 CPU/内存代价（§3.5 ⑥「数据面」） |
| **18** | **Android 平台限制**：W^X（不能用可执行文件）、`VpnService` 单实例与回环、厂商杀后台 | 装不上 / 回环死循环 / 后台被切 | 只能 `libmihomo.so` 库形态；`VpnService.protect()` 防回环；独立 `:vpn` 进程 + 前台服务通知；厂商 ROM 白名单指引写入排障手册；匿名化本地统计不依赖后台常驻 |
| **19** | **macOS 提权 helper 与公证 / Gatekeeper** | 被 Gatekeeper 拦、helper 装不上、用户不信任 | Developer ID 签名 + `notarytool` 公证（DMG 与内部可执行文件都要签）；helper 走 `SMAppService` 并在首次启用时明确说明；App 与 helper 用代码签名要求互相校验；未签名构建仅在开发/自编译路径提供并明示风险 |
| **20** | **五端维护成本与代码分叉** | 五个平台各写一套 → 质量失控 | 强制 `aether-core` 共享（业务逻辑只在 core）；平台代码只允许「桥接 + 壳」；平台差异集中在 `aether-sys/*` 与 `apps/*`；CI 五端构建矩阵 + 同一套核心单测；**Phase 1→4 递进，不并行开工** |
| **21** | **「轻量」预算不达标**（WebView 依赖、前端框架膨胀、规则库过大） | 体积/内存越做越大，「极致轻量」名不副实 | §1.3 预算为验收硬指标，写入 CI 体积门禁与 `docs/benchmarks.md`；关窗销毁 WebView 是设计不变量；禁重型 UI/图表库；内核侧按需 rule-set + 缓冲上限 + 并发限流；每 Phase 结束复核预算，超标必须优化或明确修订预算 |
| **22** | **移动端提交/回滚的进程被回收**（主 App 在验证途中被系统杀；VPN 进程在确认前重启；旧请求迟到） | 版本卡在中间状态、误提交坏配置、或旧请求覆盖新状态 | 按 §3.5 ② 协议：**主 App 只提交 `requests/<seq>.json`，VPN 进程是唯一验证/提交/回滚者**；文件锁 + 单调 `seq` + 过期请求忽略；VPN 冷启动有未决请求就继续验证，无未决请求而 `active != last_good` 才回 `last_good`；三个场景列为一等公民验收 |

### 开源许可、平台合规与分发（v1.0 / v1.1 修订）

**前提（沿用 v0.5 核验结论）**：

- **mihomo**：仓库标注 **GPL-3.0**；**究竟是 `GPL-3.0-only` 还是 `GPL-3.0-or-later` 仍待核对（附录 A）**，涉及版本选择处用条件式表述。
- **sing-box**：**GPL-3.0-or-later**，附**名称使用限制**（不得以 sing-box 名义做推广/暗示背书）。将来若加 `SingBoxAdapter`，产品命名与宣传不得借用其名称（内部文档写「兼容 sing-box 配置」可以）。
- **Wintun**：**源码与预编译 DLL 是两套不同许可**——自编译/修改受其源码 GPL-2.0 约束；直接用官方发布的**已签名 `wintun.dll`** 适用随包附带的独立预编译许可（允许随产品再分发）。落地前核对所选内核如何取得 `wintun.dll`，按其实际来源承担义务。**不能笼统写成「Wintun 是 GPL 系」。**

#### A. 项目开源策略（用户已确认「公开发布 / 开源」）

- **整体以 GPL-3.0 开源——这是项目自身的许可选择**（`GPL-3.0-only` 还是 `-or-later`：待 mihomo 变体核对后定稿；当前默认 **GPL-3.0** 与 mihomo 同版）。
- 与内核义务的关系：桌面三端是「独立进程」（下 A 情形，属解释问题）；**Android/iOS 为进程内链接（B 情形）——结合作品须满足 GPL**，因此「整体 GPL-3.0」既符合该要求、也与开源定位一致，还避免各端许可分裂。
- 仓库必备：
  - `LICENSE`（GPLv3 全文）；
  - `THIRD-PARTY-NOTICES.md`（mihomo 版本 / 版权 / 许可证 / 源码地址；规则数据来源；`wintun.dll` 的许可与来源；将来若引入 sing-box / Xray 时同步更新）；
  - `README` 的构建说明 + `docs/release.md` 的可复现构建步骤；
  - 每个 Release 附 `SHA256SUMS`（并签名）；
  - 「关于」页与下载页展示第三方许可与对应源码获取方式。
- **分发二进制时必须提供对应源码**：至少给出确切版本 tag 的公开仓库地址（GPLv3 §6(a) 的可获取方式）；**修改过 mihomo 必须公开修改**；**不得附加 GPLv3 §10 之外的额外限制**（不得禁止用户修改/替换内核；完整性校验须提供关闭/忽略路径，见下文「签名与校验」）。

#### B. 三种整合方式 × 五端落点

| 场景 | 本项目对应 | 性质 | 分发时义务 |
| --- | --- | --- | --- |
| **A. 独立进程 + 公开本地接口** | 桌面三端（Windows / macOS / Linux）+ mihomo sidecar（`external-controller`） | 通常主张独立程序交互；FSF 对「通过套接字交换复杂内部数据结构」持保留意见 → **解释问题、不是结论** | 随包分发 mihomo 二进制时按 GPLv3 §6 提供对应源码/许可证/版权声明、不加额外限制；修改过要开源修改；**自身应用是否属衍生作品不作断定——本项目的许可选择是整体 GPL-3.0 开源，因此无论桌面端如何定性都已满足义务** |
| **B. 进程内链接** | **Android**（`libmihomo.so` via JNI）、**iOS**（`Mihomo.xcframework` 嵌入 NE Extension） | **是 GPL 意义上的结合作品** | 结合作品须满足 GPL：**本项目由自身选择整体（含主 App 与 Extension）按 GPLv3 授权并分发**、提供完整对应源码与构建脚本。具体版本按 §14：内核为 `GPL-3.0-only` → 只能 GPLv3；为 `GPL-3.0-or-later` → 可选 GPLv3 或更高（mihomo 变体待核对） |
| **C. 二进制再分发** | 各端安装包 / 便携包 / APK / IPA 内附带的 mihomo 或其编译产物 | 分发受 GPL 保护的二进制 | §6：提供对应源码 + 许可证 + 版权声明；不得附加额外限制（§10）；版本与许可写入 `THIRD-PARTY-NOTICES.md` |

**§6 的两段义务不要混写**：
- **「提供对应源码」**：分发目标代码时的一般义务（商业/非商业均适用，方式见 §6(a)–(d)）。
- **「安装信息（Installation Information）」**：适用于以目标代码形式并入或专用于**用户产品（User Product）**（通常用于个人/家庭/家居用途的有形个人财产，如手机、路由器、电视）**且分发者或任何第三方保留了安装修改版目标代码的能力**的情形（还须结合分发方式与交易性质，见 §6、§7）。**例外条款是「分发者与任何第三方均未保留安装修改版目标代码的能力」（如固件烧在 ROM 里）**——「用户自己不会安装」**本身不构成豁免**。普通桌面 PC 上的独立应用一般不落入这一条；**手机是典型的「用户产品」，iOS/Android 上这条要按 §6/§7 认真逐案评估**（见 C 节）。

**签名与校验（GPLv3 §3 的准确边界）**：
- §3 约束的是「利用反规避法律或技术手段阻止用户行使许可赋予的权利」（如把作品锁进 DRM）；**它不普遍禁止代码签名或完整性校验**。
- 做法：完整性校验可以存在（防替换有价值），但**内核/驱动对用户可替换**、校验失败时给出可显式确认/关闭的路径（例如「校验不匹配，仍要使用？」）、文档说明校验行为与目的；不得把「锁定内核」作为目的。

**关于「首次启动由程序下载内核」**：只是减少安装包内含 GPL 二进制的工程手段，**不构成合规保证**——仍按 A/B/C 履行义务，并在下载页/首次运行展示第三方许可与源码地址。（本项目的桌面端正是 `fetch-core` 按 `cores.lock.json` 下载；移动端内核随包发布。）

**若将来引入 Xray（MPL-2.0，例如为 iOS 寻找非 GPL 内核）**：MPL §3.2 对**可执行形式的分发**同样有要求，不限于修改过的文件——对外分发包含 Xray 的二进制（无论是否修改）都须 (a) 告知接收者如何获取 Source Code Form；(b) 保留许可证与版权声明；修改过 Xray 文件时源码须含这些修改文件。个人自用不对外分发不触发。MPL 2.0 允许与 GPL 代码组成更大作品（有次级许可兼容条款）。

#### C. iOS：GPLv3 授权、分发渠道 与 App Store 的冲突（坦诚分析，非法律意见）

**事实 1 — 技术：iOS 只能进程内链接。** iOS 不允许外部子进程 → mihomo 以 `Mihomo.xcframework` 链接进 Extension → 属上表 **B 情形**（结合作品须满足 GPL）。**本项目自身选择整体按 GPLv3 开源**（见 A 节），与之一致。分发任何含该内核的 iOS 构建（**包括 Ad Hoc IPA 与 TestFlight 构建**）都要提供对应源码、保留声明、不得附加额外限制（GPLv3 §6/§10）。

**事实 2 — App Store 与 GPLv3 的紧张关系。** App Store 条款对 App 的使用与再分发施加 Apple 方面的限制（使用规则、Apple 为第三方受益人、DRM/完整性保护等），与 GPLv3 §10（不得附加额外限制）及 §6（提供对应源码）难以同时满足；这是 GPL 应用与 App Store 长期公认的冲突（历史上有 GPL 应用因此下架的先例）。**因此本项目不把 App Store 上架作为目标。**

**事实 3 — 「不走 App Store」也不等于「无审核 / 零门槛」。三个渠道各有明确条件（v1.1 更正）：**

| 渠道 | 谁能装 | 审核 / 限制 | GPL 义务 |
| --- | --- | --- | --- |
| **Ad Hoc 签名 IPA**（GitHub Release） | **仅限已写入 provisioning profile 的已注册设备**（需收集 UDID；每类设备数量有上限）——面向自己与少数已登记设备，**不是公开分发渠道** | 不走 App Review；但需要付费 Apple Developer Program 账号；证书/描述文件约一年到期需重签 | 照常：随 IPA 提供对应源码地址、许可证、版权声明 |
| **TestFlight** | 外部测试者（可公开链接招募）；需 App Store Connect 记录 | **外部测试的首个构建必须通过 Beta App Review（仍需审核）**，后续每个构建也要过审；Apple 的 Beta 分发条款适用 | 同 Ad Hoc（TestFlight 构建同样构成分发） |
| **源码自编译** | 有 Mac + Xcode + Apple ID 的开发者（免费账号签名约 7 天需重签；付费账号 1 年） | 无 App Review；普通用户基本走不通 | 仓库即源码——最干净 |
| （备选，不推荐）**App Store 正式上架** | 普通用户最容易的渠道 | **与 GPLv3 冲突**（事实 2） | 只有 iOS 端**不链接 GPL 内核**（路径 ②：换 MPL-2.0 的 Xray 或其它非 GPL 内核 + 自建订阅转换层）才可能成立——成本很高，需单独立项与法务确认 |

**任何经 Apple 渠道（TestFlight 外部测试 / App Store）分发的版本还必须满足的规则（App Review Guidelines 5.4 VPN Apps，以官方现行文本为准）**：
- 必须使用 `NEVPNManager` 类 API，且**要求由组织/公司开发者账号提交**（个人账号通常不被接受）；
- 必须明确声明数据收集与使用方式，**不得出售/滥用用户数据、不得用于广告等**；提及的数据披露也要真实。
- ⇒ **Ad Hoc 与自编译不经这两道审核**，但仍是 Apple 开发者体系的一部分（需要对应账号与签名）。

**给用户的结论（写入决策）**：
- **默认路径 ①**：iOS 版通过「**TestFlight（需组织账号且过 Beta 审核）** + **Ad Hoc 给已登记设备** + **源码自编译**」提供；**不承诺「普通用户一键安装」**；下载页写清每个渠道的门槛与限制。
- 若要求 iOS「普通用户能从 App Store 直接装」→ 触发**路径 ②**（iOS 端不链接 GPL 内核，另立项 + 法务确认）；否则不启用。
- **路径选择交给你（§6.2）**：A 默认路径 ①；B 路径 ②（高成本）；C 暂缓 iOS。
- **在任何路径下都不得静默把 GPL 内核塞进 App Store 包。**

**对工程量的影响**：iOS 需要管理 Ad Hoc 设备清单（UDID 收集与描述文件）、TestFlight 构建（含 5.4 所需组织账号与隐私声明材料）、以及自编译文档——这些都计入 Phase 4。

#### D. 五端分发与安全更新（沿用「不静默更新」原则）

| 平台 | 产物 | 签名 / 公证 | 更新与校验 |
| --- | --- | --- | --- |
| Windows | 便携 zip + 安装器（NSIS/WiX）；`mihomo.exe` 由 `fetch-core` 或随包 | 代码签名（Azure Trusted Signing / EV）；提权服务独立签名 | 应用内检查更新（用户确认后下载）→ 校验签名与 SHA256 → 安装；内核更新器（Phase 2）版本锁定 + 保留上一版回滚 |
| macOS | DMG（+ 可选 Homebrew Cask 提交） | Developer ID 签名 + `notarytool` 公证（App、helper、内部二进制都签） | 同 Windows |
| Linux | AppImage + deb（+ 可选 rpm / AUR） | 仓库条目/包签名（可选）；无强制 | 应用内检查或包管理器；SHA256 校验 |
| Android | APK（GitHub Release） | 发布签名 keystore（长期离线保存）；APK v2+ 签名 | 应用内检查更新 → 校验签名与 SHA256 → 引导系统安装；可选 AAB（若未来上架商店） |
| iOS | **Ad Hoc IPA（仅已注册设备，非公开渠道）/ TestFlight（外部测试首构建需 Beta 审核）/ 源码自编译** | Apple Developer Program；TestFlight 与 App Store 还需满足审核指南 5.4（VPN：组织账号 + `NEVPNManager` + 数据披露） | Ad Hoc 需重签；TestFlight 走 Apple 通道（过审）；自编译手动更新；**不承诺普通用户一键安装**（§五·合规 C） |

**共同做法**：GitHub Actions 五端构建矩阵（`windows-latest` / `macos-14` / `ubuntu-22.04` / Android：`ubuntu` + SDK/NDK / iOS：macOS runner + Xcode）；**构建期体积门禁**（对照 §1.3 预算，超标失败或告警）；发布流水线生成 `SHA256SUMS` 并签名、附 `THIRD-PARTY-NOTICES.md`、附对应源码 tag；应用内更新器**必须由用户确认**，校验失败拒绝安装并保留旧版。

#### E. 其余要点

1. **已确认公开发布/开源**：上述 GPLv3 义务全部适用（不同于 v0.5 的「仅个人自用」默认）。
2. **GPL-3.0 与 GPL-2.0-only 不兼容**：若引入 GPL-2.0-only 组件（例如自编译 Wintun），需单独处理；走官方签名 DLL 的独立预编译许可可绕开这一项。
3. **以上为工程侧合规梳理，不是法律意见**：正式发布前（尤其涉及 iOS 分发路径选择、以及若走路径 ② 的 MPL/GPL 混合）请按 GPLv3 原文（§3/§6/§7/§10/§14）逐条核对或咨询法务。
4. **任何情况下**不内置机场订阅、不附带节点；本项目只做「客户端工具」；使用说明提示遵守当地法律法规与服务条款。

---

## 六、最终确认清单（Decision Checklist）

### 6.0 已确认总纲（用户已拍板，不再重复询问）

| # | 项目 | 决定 |
| --- | --- | --- |
| 1 | 轻量技术路线 | **A：Tauri 2 + 极简前端 + 桌面端关窗销毁 WebView** |
| 2 | 目标平台 | **Windows / macOS / Linux / Android / iOS 五端** |
| 3 | 内核与模式 | **mihomo**；**TUN 与系统代理都做**（模式互斥状态机） |
| 4 | 发布方式 | **公开发布 / 开源**（整体 GPL-3.0 兼容许可） |

### 已由用户确认的 4 项（原「待最终敲定」；用户回复：`1A，2A，3A，4，Aether Clash`）

- **6.1 前端框架 → `1A` Svelte 5**（Vite + TypeScript，零重型 UI 库）✅
- **6.2 iOS 分发方式 → `2A` 接受默认路径 ①**：以 TestFlight（组织账号 + 过审）+ Ad Hoc（小范围）+ 源码自编译提供；**明示默认方案下普通用户无「一键安装」iOS 版渠道** ✅
- **6.3 五端递进 → `3A` 认可 Phase 1 → 4 递进**（Win MVP（系统代理 + TUN）→ macOS/Linux + 完整通用体验 → Android → iOS，+ 可选 sing-box 适配）✅
- **6.4 默认值 → `4` 名称改为 `Aether Clash`**；其余按默认执行 ✅：
  - 显示名 **`Aether Clash`**、仓库/目录名 **`aether-clash`**（已从 `aether-proxy` 更名）
  - 本地混合代理端口：首选 `7890`（HTTP + SOCKS 混合），冲突自动换端口；**系统代理与快照一律使用实际端口**
  - 系统代理绕过：`<local>;127.0.0.1;::1;192.168.0.0/16;10.0.0.0/8;172.16.0.0/12`
  - 测速 URL：`https://www.gstatic.com/generate_204`（可改）
  - 关窗行为（桌面）：**销毁 WebView、托盘常驻**；托盘菜单「退出」才真正退出并按所有权规则还原系统代理 / 关闭 TUN
  - 开机自启：默认关（设置里由用户勾选）
  - Linux 备选形态：提供「无 UI 常驻（systemd 用户服务跑内核 + 托盘可选）」作为可选模式

### 6.5 已随之确定的默认项（不变）

- 许可：**整体 GPL-3.0**（`-only` / `-or-later` 待 mihomo 变体核对后定稿；M1.1 生成 `LICENSE` 与 `THIRD-PARTY-NOTICES.md`）＋ 可复现构建文档。
- 分发渠道：GitHub Releases（各端产物 + `SHA256SUMS` + 对应源码 tag）+ 应用内更新器（**不静默更新**，用户确认）。
- 默认模式：桌面默认 **系统代理**（可切 TUN）；移动端默认／唯一 **VPN（TUN）**。
- 不包含服务端 / 自建节点管理 / 插件市场 / 账号云同步。

**决策记录**：用户于 Phase 0 末尾确认上述 4 项后，**Phase 0 结束并进入 Phase 1（先做 M1.1）**。

---

## 附录 A：已核验项与编码前仍需复核项

**已核验（评审阶段，v0.2–v0.5 已据此修订）：**

1. mihomo **v1.19.35**：支持 `/providers/rules`、`/dns/query`；完整配置重载为 `PUT /configs`，`PATCH /configs` 用于部分配置更新；`proxy-providers` 初始化发生在应用配置时，订阅初始化错误可能只记日志。
2. mihomo **v1.19.35** `Fetcher.startPullLoop()`：对 `proxy-providers` 的 `P.File` 建立**文件监听**，文件变化即触发更新逻辑 → 生效订阅文件不可原地覆盖（v0.3 版本隔离设计的依据）。
3. mihomo **v1.19.35** 本地 provider **路径允许目录校验**（`adapter/provider/parser.go` + `constant/path.go`，**`rule-providers` 的本地文件同样走路径解析 `rules/provider/parse.go`**）：provider 的本地文件路径必须落在 mihomo 允许的目录内（相对 `-d` 的 home 目录）→ v0.4/v0.5 因此规定 **主内核 `-d` = 数据根**、provider 与 rule-provider path 都写相对路径，G1 也带同一个 `-d`，staging 用**镜像候选相对目录**的方式让相同相对路径在 staging 的 `-d` 下解析到同一内容（含全部本地 `rule-providers` 文件）。
4. sing-box **v1.14.9**：Clash API 兼容层已含 `/connections` 与节点延迟测试接口；许可为 GPL-3.0-or-later，另附名称使用限制；1.11 起 `endpoints`（WireGuard 等）取代旧写法。
5. Xray 官方文档：已列出 **Hysteria 2** 出站与**原生 `tun` 入站**。
6. Wintun：源码与官方签名 DLL 适用不同许可（不属同一协议）。
7. mihomo `dns-hijack`：官方文档列明各平台（含 Windows / macOS）存在限制。
8. mihomo 策略组：`relay` 已移除。
9. GPLv3 §3（反规避，不普遍禁止签名校验）、§6（对应源码；**安装信息仅在「用户产品」且分发者或第三方保留了安装修改版能力时适用，例外是分发者与第三方均未保留该能力，而非「用户自己不会装」**；§7 附加条款）、§14（许可证版本选择）；MPL 2.0 §3.2（**可执行形式分发即须告知源码获取方式，不限于修改过的文件**）与官方 FAQ。

**仍需在编码前复核：**

1. **Wintun 获取方式**：所选 mihomo 版本在 Windows 上如何取得 `wintun.dll`（自带 / 运行时下载 / 用户自备），据此确定再分发义务与签名要求。
2. **本地 `type: file` 的路径细节**：`proxy-providers` 与 `rule-providers` 的 `path` 解析基准与允许目录检查（是否要求位于 `-d`、是否拒绝 `..`、绝对路径如何处理）、是否产生额外缓存文件、以及文件更新后是否需要 `PUT /providers/proxies/:name` 才会重读（若是，则纳入 G3 流程）。
3. **staging 镜像清单的完备性**：枚举候选 `final.yaml` 中所有 `type: file` 引用（`proxy-providers[*].path`、`rule-providers[*].path`、以及可能的本地 payload）与它们所在的相对目录，确认「全部镜像 + 逐文件 SHA256」能覆盖；确认镜像后 `mihomo -t -d staging-<id>` 与运行时路径解析结果一致。
4. **staging 实例的可行性验证**：同机双开 mihomo（staging 独立 `-d` + 独立运行配置 + 全部监听端口重分配）是否与主实例冲突（Wintun/TUN 不启用时预期不冲突；日志/缓存隔离）；端口「申请后释放再启动」的竞态（失败换端口重试 ≤2 次是否够）；staging 退出后的端口释放与目录清理（含强杀残留的 `runtime/staging-*` 清理）。
5. **派生 staging 配置的白名单校验实现**：需覆盖 mihomo 配置中所有会监听端口的字段（`mixed-port` / `port` / `socks-port` / `redir-port` / `tproxy-port` / `listeners` / `tunnels` / `external-controller` / `dns.listen` / `tun` 等）与运行期写路径字段（cache / profile store / 日志文件 / `external-ui`），核对 v1.19.35 的实际字段清单以免遗漏；并确认白名单里**没有** provider / rule-provider 路径（镜像已消除改写需求）。
6. **文件系统原子性**：Windows 上 `MoveFileEx` / `ReplaceFile` 覆盖式 rename 的原子性、`FlushFileBuffers`（fsync）落盘语义；确认 `.tmp → fsync → rename` 在 NTFS 上的可靠用法。
7. **注册表写入的可回滚性**：`Internet Settings` 三个值无事务，验证「逐字段写 + 回读」中断后可判定；以及 `InternetSetOption` 刷新在写中途失败时的行为。
8. **sing-box Clash API 的端点覆盖清单**：除已确认的 `/connections`、节点延迟接口外，`/proxies` 读写、`/traffic`、`/logs`、`/configs` 的可用性——决定 Phase 4 `SingBoxAdapter` 的实现方式。
9. **Xray `tun` 入站 / 出站**：Windows / 移动端平台的支持度与配置方式、是否需要额外驱动，以及与 mihomo 的成熟度差异（Phase 4 可选适配、及 iOS 路径 ② 评估时需要再做实测）。
10. **各开源项目的许可最新状态**（mihomo / sing-box / Xray-core / Wintun / 参考客户端），落地时逐一核对 LICENSE 原文（**含 mihomo 是 `GPL-3.0-only` 还是 `GPL-3.0-or-later`**——正文已按条件式表述，核实后再定稿合规 B 的版本选择）。
11. **Clash Party（原 Mihomo Party）、GUI.for.SingBox、v2rayN v7** 的仓库更名/实现形态：仅作功能拆解参考，不引用具体代码。
12. **移动端内核构建**：mihomo 是否能以 Go `c-shared` 产物直接作为 Android `.aar` 的 `libmihomo.so` 与 iOS 静态 `xcframework` 链接（需要的 build tag、导出函数面、C 回调/JNI 封装层、是否需自行加一层 Go 侧 FFI 壳）；`libmihomo` 的 Android 二进制是否自带 polyfill/基础运行时，避免 W^X 问题。
13. **Android `VpnService` 与 mihomo TUN 的对接**：`tunFd` 交给内核的方式（mihomo 是否支持接管已有 fd、需要怎样的 `tun`/`interface` 配置）；`VpnService.protect()` 之于内核出站 socket 的覆盖方式（或内核绑定底层网络接口的方案）；`:vpn` 进程存活与 Android 各版本后台限制。
14. **iOS Network Extension 关键事实**：`NEPacketTunnelProvider` 的内存上限并非 Apple 公布的固定值（社区经验 ~50MB）→ **必须按 §1.3 的口径在目标机型 + iOS 版本上实测整个 Extension 进程的 `phys_footprint`**，据此校准「≤ 35 MB 目标 / ≤ 45 MB 验收」的项目预算；Extension 里 Go 运行时行为（`GOMEMLIMIT` 是软限制，实测 `GOGC` 组合下的堆峰值）；Extension 与主 App 的 App Groups 容器路径、协调读写（`NSFileCoordinator`/文件锁）与 Darwin 通知唤醒时序；`NEVPNManager` / `NETunnelProviderManager` 在未越狱设备上的安装与启停限制。
15. **Tauri 2 移动端成熟度**：Tauri 2 的 Android / iOS 项目壳现状（插件 API、Kotlin/Swift 侧集成成本、生命周期）——决定「移动端 UI 是否复用同一套前端」还是改原生 UI 的备选路径。
16. **macOS 提权与分发**：`SMAppService` 注册 privileged helper / launchd 的可行方案与审核要求；`notarytool` 公证对内部 helper、`wintun` 类二进制与 `xcframework` 的处理；`networksetup` 对多网络服务的覆盖与权限要求。
17. **Linux 系统代理覆盖度**：GNOME `gsettings`、KDE `kioslaverc` 在主流发行版/版本的键名差异；`tun` vs `tproxy` 在用户态成本与内核配置差异；systemd 服务与 `CAP_NET_ADMIN` 两种提权方式的权限边界。
18. **Wintun 与 mihomo**：v1.19.35 在 Windows 上如何取得 `wintun.dll`（内置下载/用户自备）——关系到再分发义务与签名（与第 1 条合并核对）。
19. **GPL 相关法律核对**：(a) mihomo 的 GPL-3.0 精确变体（only / or-later）；(b) iOS 上「进程内链接 GPLv3 → App Store 分发」的合规路径选择（本文 §五·合规 C 的三条路径）；(c) 若评估路径 ②（iOS 改用 Xray/MPL-2.0）时 GPL 代码与 MPL 组件的混合边界。**均需法务确认，非本文可定论。**
20. **CI 签名与凭据**：GitHub Actions 上 Windows（Azure Trusted Signing / EV 云 HSM）、macOS（Developer ID 证书 + 公证 API key）、Android keystore、iOS 证书与 provisioning 的托管方案；**体积门禁**的阈值与失败策略先告警后阻断。
21. **iOS 数据面（Phase 4 前置 spike，go/no-go）**：`NEPacketTunnelProvider.packetFlow`（`readPackets`/`writePackets`，无 utun fd）如何与 mihomo 对接——用户态 TUN / packet 泵，或本地回环端口 + `setTunnelNetworkSettings` 路由；是否需要给 mihomo 打补丁；吞吐、CPU 与内存代价。
22. **App Group 共享容器并发**：按 Apple 对共享容器的要求，把「文件锁 + 单调 `seq` + `tmp/rename`」在 iOS 上落地（`NSFileCoordinator` 或 `flock`），验证主 App 与 Extension 同时读写 `state.json` / `requests/` / `results/` 无损坏；Android 对应 `flock` 或 Binder 串行的验证。
23. **移动端提交协议的三场景实测**：(a) 主 App 在验证途中被回收；(b) VPN 进程在写确认前被杀/重启；(c) 旧请求迟到（`seq <= state.seq`）。三者都需在真机上做故障注入验收（§3.5 ②）。
24. **Apple 渠道规则核对**（发布前）：App Review Guidelines 5.4（VPN 应用：`NEVPNManager`、组织账号、数据披露）现行文本；TestFlight 外部测试的 Beta App Review 流程；Ad Hoc 描述文件设备上限与有效期；自编译（免费/付费账号签名有效期）。
25. **Windows 测量口径核对**：WebView2 进程模型（browser/renderer/GPU/utility）在「关窗销毁」后是否确实全部退出；用进程树统计与工作集读数复现 §1.3 口径。

## 附录 B：待实测指标（五端预算验证，对应 §1.3 / §3.5 ⑥）

见 §1.3（目标预算表）、2.4（测量方法）、§3.5 ⑥（iOS 专项）。Phase 1 / 2 / 3 / 4 各自结束时在 `docs/benchmarks.md` 记录，**每项必须与 §1.3 的目标逐条对照，并写下「达标 / 未达标 + 原因 + 处理（优化或修订预算）」**：

| 阶段 | 必测项（口径按 §1.3「测量口径」；每项写设备 / OS 版本 / 构建号） |
| --- | --- |
| Phase 1（Windows） | 安装包体积（不含内核 / 含内核）；**关窗后分别记**：① 托盘/UI 主进程 ② 内核空载 ③ TUN 提权服务进程 ④ **残留 WebView2 进程树（应为 0）**；开窗瞬时增量（WebView2 进程树求和）；**冷启动记两数**：首次（含首次创建 WebView，≤ 2 s）与之后（≤ 1.5 s）；空闲 CPU（5 分钟均值）；100 连接内核 RSS；TUN 开启时 RSS；与 Tauri/Wails/Flutter 空壳量级对照 |
| Phase 2（macOS / Linux） | 同 Phase 1 口径分平台；macOS 公证后包体与 helper 进程；Linux WebKitGTK 与「无 UI 常驻（systemd 用户服务）」形态分别记录 |
| Phase 3（Android） | APK 体积（各 ABI）、`:vpn` 进程空载 / 10 / 100 连接 PSS、空闲 CPU、连接建立耗时、`protect()` 生效验证（无回环）；三个提交/回滚故障注入场景（§3.5 ②） |
| Phase 4（iOS） | **整个 Extension 进程** `phys_footprint`：空载 / 10 / 100 连接 / 持续 10 分钟峰值（**项目验收线 ≤ 45 MB，目标 ≤ 35 MB**；机型 + iOS 版本必填）、Jetsam 临界点、隧道建立耗时；主 App 被回收后 VPN 与提交/回滚是否照常；`packetFlow` 数据面吞吐与 CPU |

## 附录 C：官方来源（桌面内核与许可部分已核验；平台条目待核验）

**mihomo / sing-box / Xray（已核验）**

- mihomo API 文档：`https://wiki.metacubex.one/api/`
- mihomo 配置执行源码（provider 初始化时机）：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/hub/executor/executor.go`
- mihomo 资源拉取源码（`type: file` 文件监听）：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/component/resource/fetcher.go#L212`
- mihomo provider 路径校验源码：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/adapter/provider/parser.go#L81`
- mihomo 规则 provider 路径解析源码：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/rules/provider/parse.go#L46`
- mihomo 路径解析源码：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/constant/path.go#L79`
- mihomo 策略组源码：`https://github.com/MetaCubeX/mihomo/blob/v1.19.35/adapter/outboundgroup/parser.go`
- mihomo DNS 劫持限制（TUN 文档）：`https://wiki.metacubex.one/config/inbound/tun/`
- mihomo 发行版（各平台产物与校验）：`https://github.com/MetaCubeX/mihomo/releases`
- sing-box Clash API 源码：`https://github.com/SagerNet/sing-box/blob/v1.14.9/experimental/clashapi/server.go`
- sing-box LICENSE：`https://github.com/SagerNet/sing-box/blob/v1.14.9/LICENSE`
- sing-box 迁移文档：`https://sing-box.sagernet.org/en/docs/migration/`
- Xray Hysteria 出站：`https://xtls.github.io/en/config/outbounds/hysteria.html`
- Xray TUN 入站：`https://xtls.github.io/en/config/inbounds/tun.html`
- Wintun 许可说明：`https://www.wintun.net/`
- GPLv3 原文（§3 反规避 / §6 对应源码与安装信息 / §7 附加条款 / §14 版本选择）：`https://www.gnu.org/licenses/gpl-3.0.en.html`
- MPL 2.0 原文（§3.2 可执行形式的源码获取告知）：`https://www.mozilla.org/en-US/MPL/2.0/`
- MPL 2.0 官方 FAQ（第 7、8 问等）：`https://www.mozilla.org/en-US/MPL/2.0/FAQ/`

**平台与工具链（v1.0 新增；均为官方文档入口，编码前需按所用版本确认具体页面）**

- Tauri 2（桌面 + 移动端）：`https://v2.tauri.app/`
- Android `VpnService`：`https://developer.android.com/reference/android/net/VpnService`
- Android W^X / 可执行文件限制（应用安全与执行限制说明）：`https://developer.android.com/privacy-and-security/risks/insecure-executable-files`（页面以官方现行文档为准）
- Apple Network Extension：`https://developer.apple.com/documentation/networkextension`
- `NEPacketTunnelProvider`：`https://developer.apple.com/documentation/networkextension/nepackettunnelprovider`
- App Groups（共享容器）：`https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.application-groups`
- App Store 审核指南（含 2.5.x 软件要求）：`https://developer.apple.com/app-store/review/guidelines/`
- App Review Guidelines 5.4（VPN Apps）：`https://developer.apple.com/app-store/review/guidelines/#vpn-apps`
- TestFlight（含外部测试需 Beta App Review 的说明）：`https://developer.apple.com/testflight/`
- Ad Hoc 描述文件（仅已注册设备）：`https://developer.apple.com/help/account/provisioning-profiles/create-an-ad-hoc-provisioning-profile/`
- App Extension 共享容器与同步要求（App Groups 文件协调）：`https://developer.apple.com/library/archive/documentation/General/Conceptual/ExtensibilityPG/ExtensionScenarios.html`
- Go 运行时内存限制（`GOMEMLIMIT` 为软限制）：`https://pkg.go.dev/runtime/debug#SetMemoryLimit`
- WebView2 进程模型（browser/renderer/GPU/utility）：`https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model`
- macOS `networksetup`：`https://ss64.com/mac/networksetup.html`（第三方速查；官方为 `man networksetup`）
- Windows `InternetSetOption`：`https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-internetsetoptionw`
- Go GC 指南（`GOMEMLIMIT` / `GOGC`）：`https://go.dev/doc/gc-guide`
- Wintun：`https://www.wintun.net/`

## 附录 D：如果不用自研，直接能用的现成品（对照参考）

| 需求 | 现成项目 | 与本项目的关系 |
| --- | --- | --- |
| 通用 mihomo GUI | Clash Verge Rev / Clash Party / FlClash | 若嫌自研麻烦，用它即可；本项目吸收其设计并做减法 |
| 仅订阅转换 | Sub-Store / subconverter | 可独立部署，用于多订阅合并；本项目 Phase 2 参考其 Operator 模型 |
| 服务端节点部署 | 各类 sing-box / xray 一键脚本与面板 | 本项目不含服务端；若有自建需求，先用现成方案验证再决定是否单独立项 |
