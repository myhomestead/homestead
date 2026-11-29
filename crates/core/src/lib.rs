//! Homestead2 core: the family data store.
//!
//! One SQLite database holds every record a family's apps share. Records
//! belong to collections of built-in core types (`receipts`, `photos`, ...),
//! carry an owner (the household or one person), and keep a full revision
//! history. Deleting is soft, so anything can be restored.
//!
//! The shapes follow the AEP API standard (<https://aep.dev>): resource paths
//! like `receipts/rc8f3k2m9q`, lowercase IDs that start with a letter, JSON
//! Merge Patch updates guarded by ETags, CEL filters, and page tokens.

pub mod access;
pub mod agent_tasks;
pub mod ai;
pub mod app;
pub mod app_disk;
pub mod auth;
pub mod backup;
pub mod bindings;
pub mod blob;
pub mod connect;
pub mod error;
pub mod examples;
pub mod feed;
pub mod filter;
pub mod ids;
pub mod inbox;
pub mod ingest;
pub mod lenses;
pub mod media;
pub mod merge;
pub mod oauth;
pub mod proposal;
pub mod registry;
pub mod schema;
pub mod search;
pub mod seed;
pub mod share;
pub mod skills;
pub mod steward;
pub mod store;
pub mod timefmt;

pub use access::{
    AccessPolicy, BlobDownloadAccess, BlobMode, BlobPolicy, CapabilitySpec, EffectivePermissions,
    Grant, GrantFilter, GrantPatch, Group, InheritanceEdge, MemberDefault, NewGrant, RecordVerb,
    RolePolicy, VisibilityFilter,
};
pub use agent_tasks::AgentTask;
pub use ai::{
    AiAuditEntry, AiSettings, AiUsageDaily, AppAiPolicy, ChatGptAuthStore, ChatGptProfile,
    CloudProviderConfig, LocalProviderConfig, TierAssignment, TierMap,
};
pub use app_disk::AppDiskStatus;
pub use auth::{
    validate_accent_color, validate_emblem, Access, App, AuthEvent, Device, Invite,
    OnboardingEvents, OnboardingInvite, OnboardingSession, Passkey, Principal, Role,
    ALLOWED_ACCENT_COLORS, ALLOWED_EMBLEMS, DEFAULT_ACCENT_COLOR, DEFAULT_EMBLEM,
};
pub use bindings::{
    AppSchemaRecord, Binding, CollectionResolution, EvolutionTier, NewBinding, SchemaChange,
    SchemaDiff,
};
pub use blob::{Blob, BlobDerived};
pub use error::{Error, Result};
pub use inbox::{InboxItem, InboxSettings};
pub use ingest::{
    FinishSourceRun, IngestBlob, IngestHints, IngestItem, IngestedItemRecord, InstalledSource,
    NewPipeline, Pipeline, SourceAuthStatus, SourceCapabilities, SourceConfigField,
    SourceInstallPreview, SourceManifest, SourceRun, SourceSecrets, SourceSecretsPatch,
    SourceTrigger, UpdatePipeline,
};
pub use lenses::{CollectionHistoryEntry, LensOp, LensStep, StoredLens};
pub use schema::{people_collection, validate_collection_spec, Collection, Field, Kind};
pub use search::SearchHit;
pub use store::{ListParams, ListResult, Resource, Revision, Store, UndoReport};
