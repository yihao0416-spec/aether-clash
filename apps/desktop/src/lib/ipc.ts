// Typed wrappers around the Tauri commands exposed by src-tauri/src/commands.rs.
// Dependency-free except for @tauri-apps/api/core so the bundle stays minimal.
//
// Tauri 2 argument naming: Rust `snake_case` parameters are mapped to JS
// `camelCase` keys by default (`user_agent` → `userAgent`, `timeout_ms` →
// `timeoutMs`, `json_text` → `jsonText`). `Option<T>` parameters are always
// sent explicitly (as `null` when unset) so serde never sees a missing field.

import { invoke } from '@tauri-apps/api/core';

// ---------------------------------------------------------------------------
// Shared types
// ---------------------------------------------------------------------------

export type KernelState =
  | 'stopped'
  | 'starting'
  | 'verifying'
  | 'running'
  | 'reloading'
  | 'rolling_back'
  | 'failed';

export type ProxyMode = 'direct' | 'system_proxy' | 'tun' | 'both';

export type RuleMode = 'rule' | 'global' | 'direct';

export interface AppInfo {
  name: string;
  version: string;
  core_version: string;
  platform: string;
  data_root: string;
  /** Filled in by the UI from cores.lock.json (not sent by the backend). */
  kernel_version?: string;
}

export interface CoreStatus {
  kernel_state: KernelState;
  mode: ProxyMode;
  preferred_mode?: ProxyMode;
  proxy_allowed: boolean;
  last_good_valid: boolean;
  last_good: string | null;
  pending_mode: ProxyMode | null;
}

export interface CoresLockAsset {
  platform: string;
  asset: string | null;
  binaries: string[];
  sha256: string;
}

export interface CoresLock {
  schema: number;
  kernel: string;
  version: string;
  assets: CoresLockAsset[];
}

/** Live runtime metrics from `runtime_metrics` (all values are real). */
export interface RuntimeMetrics {
  app_memory_bytes: number;
  kernel_memory_bytes: number;
  uptime_secs: number;
  mixed_port: number | null;
  local_ip: string | null;
}

export interface SubscriptionUserinfo {
  upload?: number | null;
  download?: number | null;
  total?: number | null;
  expire?: number | null;
}

export interface ProfileMeta {
  id: string;
  name: string;
  automatic_name?: string | null;
  url: string | null;
  user_agent: string | null;
  updated_at: number;
  userinfo: SubscriptionUserinfo | null;
  active: boolean;
  last_error: string | null;
}

export interface ProfileSummary {
  meta: ProfileMeta;
  versions: string[];
  active_version: string | null;
  last_good: string | null;
  queued_version?: string | null;
  /** Link to the VPN/local config file this profile was detected from. */
  local_source: LocalSourceLink | null;
}

export interface LocalSourceLink {
  source_path: string;
  digest: string;
  pending_version: string | null;
  applied_version: string | null;
  applied_digest: string | null;
  imported_at: number;
  synced_at: number;
  adopted?: boolean;
}

export {
  isPendingDiscovered,
  isDuplicateOfMine,
  partitionProfiles,
} from './profile-filter';

export interface LocalImportReport {
  profile_id: string;
  version: string | null;
  kind: 'clash_yaml' | 'clash_yaml_base64' | 'node_list' | null;
  digest: string;
  /** `false` when the file content matches the last import (no new version). */
  changed: boolean;
  /** `true` while the imported version is waiting for explicit apply. */
  pending: boolean;
  error: string | null;
}

export type VpnScanStatus = 'imported' | 'updated' | 'unchanged' | 'failed';

export interface VpnScanItem {
  profile_id: string;
  name: string;
  source_path: string;
  client: string;
  version: string | null;
  status: VpnScanStatus;
  pending: boolean;
  error: string | null;
}

export interface VpnScanReport {
  metadata_updated: number;
  searched_roots: string[];
  detected_clients: string[];
  found: number;
  imported: number;
  updated: number;
  unchanged: number;
  failed: number;
  skipped: number;
  items: VpnScanItem[];
  errors: string[];
}

export interface GateReport {
  gate: string;
  ok: boolean;
  detail: string;
}

export interface ApplyOutcome {
  ok: boolean;
  version: string | null;
  gates: GateReport[];
  error: string | null;
  rollback_failed: boolean;
}

export interface UpdateReport {
  profile_id: string;
  version: string | null;
  kind: 'clash_yaml' | 'clash_yaml_base64' | 'node_list' | null;
  outcome: ApplyOutcome;
  error: string | null;
}

export interface ModeResult {
  mode: string;
  ok: boolean;
  message: string | null;
}

export interface TunStatus {
  running: boolean;
  pid: number | null;
  last_error: string | null;
}

export interface TrafficPoint {
  up: number;
  down: number;
}

export interface LogLine {
  level: string;
  payload: string;
}

/** Raw mihomo proxy entry as returned by `/proxies`. */
export interface ProxyEntry {
  name?: string;
  type?: string;
  now?: string;
  all?: string[];
  history?: { delay?: number }[];
  alive?: boolean;
  hidden?: boolean;
  udp?: boolean;
}

export type ProxyMap = Record<string, ProxyEntry>;

export interface ProxyPreview {
  version: string;
  proxies: ProxyMap;
  missing_providers: boolean;
}

export function previewDelays(id: string, version: string, names: string[]): Promise<Record<string, number>> {
  return invoke('preview_delays', { id, version, names });
}

export function previewProxies(id: string): Promise<ProxyPreview> {
  return invoke<ProxyPreview>('preview_proxies', { id });
}

export interface SystemConnection {
  localIp: string;
  localPort: number;
  remoteIp: string;
  remotePort: number;
  processId: number;
  processName?: string | null;
  protocol?: string;
  source?: string;
}

export function systemConnections(): Promise<SystemConnection[]> {
  return invoke<SystemConnection[]>('system_connections');
}

/** One connection from mihomo `/connections`. */
export interface ConnectionEntry {
  id: string;
  metadata?: {
    network?: string;
    type?: string;
    host?: string;
    destinationIP?: string;
    destinationPort?: string | number;
    processPath?: string;
    sourceIP?: string;
    sourcePort?: string | number;
  };
  upload?: number;
  download?: number;
  start?: string;
  chains?: string[];
  rule?: string;
  rulePayload?: string;
}

export interface ConnectionsResponse {
  connections: ConnectionEntry[];
  /** Full counts when the caller requests a limited set of rows. */
  total?: number;
  tcp?: number;
}

// ---------------------------------------------------------------------------
// App / status
// ---------------------------------------------------------------------------

export function appInfo(): Promise<AppInfo> {
  return invoke<AppInfo>('app_info');
}

export function coreStatus(): Promise<CoreStatus> {
  return invoke<CoreStatus>('core_status');
}

/**
 * `true` while the backend is switching the proxy mode — including a switch
 * started from the tray or the launch-time restore, and one that is still
 * queued behind an administrator prompt. The UI must not start another kernel /
 * proxy operation while this holds.
 */
export function modeSwitchActive(): Promise<boolean> {
  return invoke<boolean>('mode_switch_active');
}

/** Raw text of the embedded `cores.lock.json` (parsed by the UI). */
export function coreLock(): Promise<string> {
  return invoke<string>('core_lock');
}

export function kernelHealthCheck(): Promise<string | null> {
  return invoke<string | null>('kernel_health_check');
}

/** Live runtime metrics (memory / uptime / port / LAN IP) for the dashboard. */
export function runtimeMetrics(): Promise<RuntimeMetrics> {
  return invoke<RuntimeMetrics>('runtime_metrics');
}

/** Public egress IP + geo as seen by the outside world (null when unknown). */
export interface EgressInfo {
  ip: string;
  country_code: string | null;
  org: string | null;
  ip_type?: 'residential' | 'datacenter' | 'mobile' | null;
  quality?: 'excellent' | 'good' | 'fair' | 'poor' | null;
  latency_ms?: number | null;
  is_proxy?: boolean | null;
}

/** Probe the public egress IP (through the tunnel when a kernel is running). */
export function egressIpInfo(): Promise<EgressInfo | null> {
  return invoke<EgressInfo | null>('egress_ip_info');
}

// ---------------------------------------------------------------------------
// Launch preferences (auto start kernel / restore last mode)
// ---------------------------------------------------------------------------

export type FloatingStyle = 'orb' | 'cat';

export interface AppPrefs {
  auto_start_kernel: boolean;
  restore_last_mode: boolean;
  last_mode: ProxyMode;
  close_action: CloseAction;
  floating_enabled: boolean;
  floating_style: FloatingStyle;
  floating_pos: [number, number] | null;
  floating_size: [number, number] | null;
  auto_check_updates: boolean;
  skipped_update_version: string | null;
  auto_check_kernel_updates: boolean;
  skipped_kernel_update_version: string | null;
}

/** What happens when the main window is closed. */
export type CloseAction = 'ask' | 'tray' | 'exit';

export function appPrefsGet(): Promise<AppPrefs> {
  return invoke<AppPrefs>('app_prefs_get');
}

/** Patch the launch preferences; omitted fields keep their current value. */
export function appPrefsSet(patch: {
  autoStartKernel?: boolean;
  restoreLastMode?: boolean;
  closeAction?: CloseAction;
  floatingEnabled?: boolean;
  floatingStyle?: FloatingStyle;
  floatingPos?: [number, number];
  autoCheckUpdates?: boolean;
  skippedUpdateVersion?: string;
  autoCheckKernelUpdates?: boolean;
  skippedKernelUpdateVersion?: string;
}): Promise<AppPrefs> {
  return invoke<AppPrefs>('app_prefs_set', {
    autoStartKernel: patch.autoStartKernel ?? null,
    restoreLastMode: patch.restoreLastMode ?? null,
    closeAction: patch.closeAction ?? null,
    floatingEnabled: patch.floatingEnabled ?? null,
    floatingStyle: patch.floatingStyle ?? null,
    floatingPos: patch.floatingPos ?? null,
    autoCheckUpdates: patch.autoCheckUpdates ?? null,
    skippedUpdateVersion: patch.skippedUpdateVersion ?? null,
    autoCheckKernelUpdates: patch.autoCheckKernelUpdates ?? null,
    skippedKernelUpdateVersion: patch.skippedKernelUpdateVersion ?? null,
  });
}

/** Hide the main window (the process stays alive in the tray). */
export function appCloseToTray(): Promise<void> {
  return invoke<void>('app_close_to_tray');
}

/** Restore the system proxy, stop TUN + the kernel, then exit. */
export function appQuit(): Promise<void> {
  return invoke<void>('app_quit');
}

// ---------------------------------------------------------------------------
// Floating ball (independent always-on-top window)
// ---------------------------------------------------------------------------

/** Show / hide the floating ball. Returns the state that took effect. */
export function floatingToggle(enabled?: boolean): Promise<boolean> {
  return invoke<boolean>('floating_toggle', { enabled: enabled ?? null });
}

/** Resize the floating window between the collapsed pill and the panel. */
export function floatingSetExpanded(expanded: boolean): Promise<void> {
  return invoke<void>('floating_set_expanded', { expanded });
}

/** Remember where the user dropped the floating ball (physical pixels). */
export function floatingSavePos(x: number, y: number): Promise<void> {
  return invoke<void>('floating_save_pos', { x: Math.round(x), y: Math.round(y) });
}

/** Resize the expanded floating panel (logical pixels) and optionally persist it. */
export function floatingSetSize(
  width: number,
  height: number,
  persist = true,
): Promise<[number, number]> {
  return invoke<[number, number]>('floating_set_size', {
    width: Math.round(width),
    height: Math.round(height),
    persist,
  });
}

/** Switch the collapsed floating widget style (`orb` | `cat`) and resize live. */
export function floatingSetStyle(style: FloatingStyle): Promise<AppPrefs> {
  return invoke<AppPrefs>('floating_set_style', { style });
}

/** Bring the main window up (from the floating ball). */
export function floatingShowMain(): Promise<void> {
  return invoke<void>('floating_show_main');
}

// ---------------------------------------------------------------------------
// Kernel version / update
// ---------------------------------------------------------------------------

export interface KernelVersionInfo {
  current_path: string;
  current_version: string | null;
  installed: string[];
  platform: string;
}

export interface KernelUpdateInfo {
  current_version: string | null;
  latest_version: string;
  has_update: boolean;
  published_at: string | null;
  release_url: string | null;
  asset_name: string | null;
  asset_url: string | null;
  asset_size: number | null;
  sha256: string | null;
  notes: string | null;
}

export function kernelVersionInfo(): Promise<KernelVersionInfo> {
  return invoke<KernelVersionInfo>('kernel_version_info');
}

export function kernelCheckUpdate(): Promise<KernelUpdateInfo> {
  return invoke<KernelUpdateInfo>('kernel_check_update');
}

export function kernelUpdate(): Promise<KernelUpdateInfo> {
  return invoke<KernelUpdateInfo>('kernel_update');
}

// ---------------------------------------------------------------------------
// App self-update (GitHub Releases)
// ---------------------------------------------------------------------------

export interface AppUpdateHighlights {
  purpose: string;
  features: string[];
  fixes: string[];
  improvements: string[];
}

export interface AppUpdateSnapshot {
  currentVersion: string;
  status: 'idle' | 'checking' | 'up_to_date' | 'available' | 'downloading' | 'ready' | 'applying' | 'error';
  latestVersion: string;
  tag: string;
  publishedAt: string;
  releaseNotes: string;
  releaseUrl: string;
  assetName: string;
  downloadUrl: string;
  expectedSha256: string;
  verifiedSha256: string;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  canAutoUpdate: boolean;
  autoUpdateBlockedReason: string;
  error: string;
  checkedAt: string;
  message: string;
  highlights: AppUpdateHighlights | null;
}

export function appUpdateStatus(): Promise<AppUpdateSnapshot> {
  return invoke<AppUpdateSnapshot>('app_update_status');
}

export function appUpdateCheck(): Promise<AppUpdateSnapshot> {
  return invoke<AppUpdateSnapshot>('app_update_check');
}

export function appUpdateDownload(): Promise<AppUpdateSnapshot> {
  return invoke<AppUpdateSnapshot>('app_update_download');
}

export function appUpdateApply(): Promise<AppUpdateSnapshot> {
  return invoke<AppUpdateSnapshot>('app_update_apply');
}

export function openExternalUrl(url: string): Promise<void> {
  return invoke<void>('open_external_url', { url });
}

// ---------------------------------------------------------------------------
// Traffic statistics
// ---------------------------------------------------------------------------

export interface TrafficTotals {
  up: number;
  down: number;
}

export interface TrafficDayBucket {
  date: string;
  up: number;
  down: number;
}

export interface TrafficRankEntry {
  name: string;
  up: number;
  down: number;
  count: number;
}

export interface TrafficStats {
  session: TrafficTotals;
  today: TrafficTotals;
  today_date: string;
  days: TrafficDayBucket[];
  total: TrafficTotals;
  nodes: TrafficRankEntry[];
  domains: TrafficRankEntry[];
  rules: TrafficRankEntry[];
  updated_at: number;
}

export function trafficStats(): Promise<TrafficStats> {
  return invoke<TrafficStats>('traffic_stats');
}

export function resetTrafficStats(): Promise<void> {
  return invoke<void>('reset_traffic_stats');
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

export function listProfiles(): Promise<ProfileSummary[]> {
  return invoke<ProfileSummary[]>('list_profiles');
}

export function saveProfile(
  id: string,
  name: string,
  url?: string | null,
  userAgent?: string | null,
): Promise<void> {
  return invoke<void>('save_profile', {
    id,
    name,
    url: url ?? null,
    userAgent: userAgent ?? null,
  });
}

export function removeProfile(id: string): Promise<void> {
  return invoke<void>('remove_profile', { id });
}

export function switchProfile(id: string): Promise<UpdateReport> {
  return invoke<UpdateReport>('switch_profile', { id });
}

export function importPasted(id: string, name: string, content: string): Promise<UpdateReport> {
  return invoke<UpdateReport>('import_pasted', { id, name, content });
}

export function refreshProfile(id: string): Promise<UpdateReport> {
  return invoke<UpdateReport>('refresh_profile', { id });
}

export function refreshProfileMetadata(id: string): Promise<boolean> {
  return invoke<boolean>('refresh_profile_metadata', { id });
}

/** Scan installed VPN clients and import every detected profile as pending. */
export function scanVpnProfiles(): Promise<VpnScanReport> {
  return invoke<VpnScanReport>('scan_vpn_profiles');
}

/** Re-read a profile's linked VPN config file; changed content becomes pending. */
export function syncLocalFile(id: string): Promise<LocalImportReport> {
  return invoke<LocalImportReport>('sync_local_file', { id });
}

/** Move a discovered local VPN profile into `我的订阅` without restarting the kernel. */
export function adoptLocalProfile(id: string): Promise<void> {
  return invoke<void>('adopt_local_profile', { id });
}

export function readOverride(id: string): Promise<string | null> {
  return invoke<string | null>('read_override', { id });
}

export function saveOverride(id: string, text: string | null): Promise<UpdateReport> {
  return invoke<UpdateReport>('save_override', { id, text });
}

export function reapplyProfile(id: string): Promise<UpdateReport> {
  return invoke<UpdateReport>('reapply_profile', { id });
}

// ---------------------------------------------------------------------------
// Kernel
// ---------------------------------------------------------------------------

export function kernelStart(id: string): Promise<UpdateReport> {
  return invoke<UpdateReport>('kernel_start', { id });
}

export function kernelStop(): Promise<void> {
  return invoke<void>('kernel_stop');
}

export function kernelRunning(): Promise<boolean> {
  return invoke<boolean>('kernel_running');
}

export function listProxies(): Promise<ProxyMap> {
  return invoke<ProxyMap>('list_proxies');
}

export async function proxySnapshot(revision: number): Promise<[number, ProxyMap | null]> {
  const result = await invoke<ProxyMap | [number, ProxyMap | null]>('list_proxies', { revision });
  // An older host may return the full catalog regardless of the revision.
  return Array.isArray(result) ? result : [0, result];
}

export function selectProxy(group: string, name: string): Promise<void> {
  return invoke<void>('select_proxy', { group, name });
}

/**
 * Delay-probe budget shared by every UI caller and by the backend default
 * (`commands::proxy_delay`: `timeout_ms.unwrap_or(3000)`). The Rust controller
 * client is given this budget plus a 1.0 s transport margin, so a slow but
 * successful probe is never reported as a local timeout.
 */
export const DELAY_TIMEOUT_MS = 3000;

export function proxyDelay(
  name: string,
  url: string,
  timeoutMs?: number | null,
): Promise<number> {
  return invoke<number>('proxy_delay', { name, url, timeoutMs: timeoutMs ?? null });
}

export function groupDelay(
  group: string,
  url: string,
  timeoutMs?: number | null,
): Promise<Record<string, number>> {
  return invoke<Record<string, number>>('group_delay', { group, url, timeoutMs: timeoutMs ?? null });
}

export function connections(limit?: number): Promise<ConnectionsResponse> {
  return invoke<ConnectionsResponse>('connections', { limit });
}

export function closeConnections(): Promise<void> {
  return invoke<void>('close_connections');
}

export function patchMode(mode: RuleMode): Promise<void> {
  return invoke<void>('patch_mode', { mode });
}

export function getRuleMode(): Promise<RuleMode> {
  return invoke<RuleMode>('get_rule_mode');
}

// ---------------------------------------------------------------------------
// Proxy mode / system integration
// ---------------------------------------------------------------------------

export function setMode(mode: ProxyMode, enabled: boolean): Promise<ModeResult> {
  return invoke<ModeResult>('set_mode', { mode, enabled });
}

export function resetProxy(force: boolean): Promise<string> {
  return invoke<string>('reset_proxy', { force });
}

export function autostartGet(): Promise<boolean> {
  return invoke<boolean>('autostart_get');
}

export function autostartSet(enabled: boolean): Promise<void> {
  return invoke<void>('autostart_set', { enabled });
}

export function tunStatus(): Promise<TunStatus> {
  return invoke<TunStatus>('tun_status');
}

export function tunServiceInstalled(): Promise<boolean> {
  return invoke<boolean>('tun_service_installed');
}

export function installTunService(): Promise<string> {
  return invoke<string>('install_tun_service');
}

export function uninstallTunService(): Promise<string> {
  return invoke<string>('uninstall_tun_service');
}

// ---------------------------------------------------------------------------
// Observability / diagnostics
// ---------------------------------------------------------------------------

export function trafficRecent(limit?: number | null): Promise<TrafficPoint[]> {
  return invoke<TrafficPoint[]>('traffic_recent', { limit: limit ?? null });
}

export function logsRecent(limit?: number | null): Promise<LogLine[]> {
  return invoke<LogLine[]>('logs_recent', { limit: limit ?? null });
}

export function obsAttach(): Promise<boolean> {
  return invoke<boolean>('obs_attach');
}

export function obsStop(): Promise<boolean> {
  return invoke<boolean>('obs_stop');
}

/** Sanitize + self-check a diagnostic bundle (JSON text). Returns an envelope
 *  JSON `{ sanitized, stats }`; rejects when the field-level self-check fails. */
export function sanitizeDiagnostic(jsonText: string): Promise<string> {
  return invoke<string>('sanitize_diagnostic', { jsonText });
}

/** Build, sanitize and self-check a diagnostic bundle from the live state. */
export function exportDiagnostic(): Promise<string> {
  return invoke<string>('export_diagnostic');
}

// ---------------------------------------------------------------------------
// Independent-channel bandwidth speed test
// ---------------------------------------------------------------------------

export type SpeedTestPreset = 'light' | 'standard';
export type SpeedTestThreads = 'multi' | 'single';
export type SpeedTestEndpointKind = 'cloudflare' | 'custom';
export type SpeedTestStatus =
  | 'idle'
  | 'preparing'
  | 'ping'
  | 'download'
  | 'upload'
  | 'done'
  | 'cancelled'
  | 'error';

export type SpeedTestTarget =
  | { kind: 'current_exit'; resolved_node?: string | null }
  | { kind: 'node'; name: string; profile_id?: string | null }
  | { kind: 'direct' };

export interface SpeedTestRequest {
  target: SpeedTestTarget;
  preset: SpeedTestPreset;
  threads: SpeedTestThreads;
  endpoint_kind: SpeedTestEndpointKind;
  custom_down_url?: string | null;
  custom_up_url?: string | null;
}

export interface SpeedTestSample {
  elapsed_ms: number;
  bytes_per_sec: number;
}

export interface SpeedTestSnapshot {
  run_id: number;
  status: SpeedTestStatus;
  target_kind: 'current_exit' | 'node' | 'direct';
  target_name: string;
  preset: SpeedTestPreset;
  threads: SpeedTestThreads;
  endpoint_label: string;
  isolated_channel: boolean;
  physical_interface: string | null;
  progress: number;
  ping_ms: number | null;
  jitter_ms: number | null;
  ping_samples: number[];
  down_current_bps: number;
  down_avg_bps: number;
  down_peak_bps: number;
  down_bytes: number;
  down_duration_ms: number;
  down_samples: SpeedTestSample[];
  up_current_bps: number;
  up_avg_bps: number;
  up_peak_bps: number;
  up_bytes: number;
  up_duration_ms: number;
  up_samples: SpeedTestSample[];
  upload_skipped_reason: string | null;
  total_bytes: number;
  started_at: number | null;
  finished_at: number | null;
  error: string | null;
}

export function speedtestStatus(): Promise<SpeedTestSnapshot> {
  return invoke<SpeedTestSnapshot>('speedtest_status');
}

export function speedtestStart(request: SpeedTestRequest): Promise<SpeedTestSnapshot> {
  return invoke<SpeedTestSnapshot>('speedtest_start', { request });
}

export function speedtestCancel(): Promise<void> {
  return invoke<void>('speedtest_cancel');
}
