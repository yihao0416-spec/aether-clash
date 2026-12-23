//! Profile storage: immutable version directories + single-pointer state,
//! profile metadata, config rendering and staging plans.

pub mod fetch;
pub mod manager;
pub mod render;
pub mod staging;
pub mod store;

pub use fetch::{fetch_subscription, FetchOutcome, HttpGetResponse, HttpGetter, DEFAULT_USER_AGENT};
pub use manager::{now_epoch_secs, ProfileManager, ProfileMeta, ProfilesFile, SubscriptionUserinfo};
pub use render::{
    apply_runtime, deep_merge, detect_kind, local_file_paths, render, RenderInput, Rendered,
    RuntimeSettings, SourceKind,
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
