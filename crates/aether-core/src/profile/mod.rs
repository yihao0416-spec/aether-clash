//! Profile storage: immutable version directories + single-pointer state,
//! profile metadata, config rendering and staging plans.

pub mod fetch;
pub mod local_import;
pub mod manager;
pub mod render;
pub mod staging;
pub mod store;
pub mod vpn_scan;

pub use fetch::{
    fetch_subscription, validate_subscription_url, FetchOutcome, HttpGetResponse, HttpGetter,
    DEFAULT_USER_AGENT,
};
pub use local_import::{
    read_local_config, read_local_source_link, source_path_key, write_local_source_link,
    LocalSourceLink, LOCAL_SOURCE_FILE, MAX_LOCAL_CONFIG_BYTES,
};
pub use manager::{now_epoch_secs, ProfileManager, ProfileMeta, ProfilesFile, SubscriptionUserinfo};
pub use render::{
    apply_runtime, deep_merge, detect_kind, local_file_paths, render, validate_override, RenderInput,
    Rendered, RuntimeSettings, SourceKind,
};
pub use staging::{
    build_plan, derive_staging_config, diff_paths, is_whitelisted, StagingPlan, StagingPorts,
    STAGING_PREFIX, STAGING_WHITELIST,
};
pub use store::{
    atomic_write, read_state_file, CommitReport, NoHistoryReason, StatePointer, StateSource,
    StartupDecision, StartupOutcome, VersionFileEntry, VersionId, VersionManifest, VersionStore,
    META_FILE, STATE_BAK_FILE, STATE_FILE, VERSIONS_DIR,
};
pub use vpn_scan::{
    default_vpn_profile_roots, discover_vpn_profiles, discover_vpn_profiles_in,
    is_clash_profile_yaml, VpnDiscovery, VpnProfileCandidate, VpnProfileRoot, MAX_VPN_PROFILES,
};
