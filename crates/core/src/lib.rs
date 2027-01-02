//! Homestead core: the SQLite data store, dynamic AEP schema registry, and policy engine.
//!
//! One SQLite database holds every dynamic collection, revision history, auth
//! credential, permission policy, proposal, hook/action outbox, and encrypted
//! backup state. Deleting is soft, so records can be restored.
//!
//! The shapes follow the AEP API standard (<https://aep.dev>): resource paths
//! like `tasks/tk8f3k2m9q`, lowercase IDs that start with a letter, JSON
//! Merge Patch updates guarded by ETags, CEL filters, and page tokens.

pub mod access;
pub mod ai;
pub mod auth;
pub mod auth_v2;
pub mod backup;
pub mod blob;
pub mod blob_store;
pub mod db;
pub mod device_flow;
pub mod error;
pub mod feed;
pub mod filter;
pub mod grants;
pub mod groups;
pub mod guardrails;
pub mod hooks;
pub mod ids;
pub mod manifest;
pub mod merge;
pub mod oauth;
pub mod oauth_providers;
pub mod operations;
pub mod paths;
pub mod policy;
pub mod proposals;
pub mod schema;
pub mod search;
pub mod store;
pub mod timefmt;

pub use access::{ExplainPolicyInput, RecordVerb, VisibilityFilter};
pub use ai::{
    AiAuditEntry, AiSettings, AiUsageDaily, AppAiPolicy, ChatGptAuthStore, ChatGptProfile,
    CloudProviderConfig, LocalProviderConfig, TierAssignment, TierMap,
};
pub use auth::{
    validate_accent_color, validate_emblem, Access, App, AuthEvent, Device, IssueTokenOptions,
    IssuedToken, Passkey, Principal, ALLOWED_ACCENT_COLORS, ALLOWED_EMBLEMS, DEFAULT_ACCENT_COLOR,
    DEFAULT_EMBLEM,
};
pub use auth_v2::{
    AuthSettings, AuthSettingsPatch, PublicAuthConfig, SignupMode, Superuser, UserInvite,
    VerificationTokenResult, MAX_INVITE_METADATA_BYTES,
};
pub use oauth_providers::{
    CompletedOAuthLogin, ConsumedOAuthState, ExternalUserProfile, OAuthIdentity,
    OAuthProviderConfig, OAuthProviderPublic, StartedOAuthFlow, UpsertOAuthProviderInput,
};
pub use blob::{Blob, BlobDerived};
pub use blob_store::{
    BlobBackend, BlobBackendConfig, BlobEnvOverrides, BlobReadStream, LocalFsBlobBackend,
    S3BlobBackend, S3BlobConfig,
};
pub use db::{
    DatabaseConfig, DatabaseEnvOverrides, DbBackend, DbConn, DbExecutor, DbExecutorExt, DbFuture,
    DbTransaction, DbTx, FromSqlValue, SqlDialect, SqlRow, SqlValue, SqliteBackend, ToSqlParam,
};
pub use device_flow::{
    ApproveDeviceInput, DeviceAuthorizationInfo, DeviceAuthorizationStart, DEVICE_GRANT_TYPE,
};
pub use error::{Error, Result};
pub use grants::{CreateGrantInput, Grant, GrantEffect};
pub use groups::{AddGroupMemberInput, CreateGroupInput, Group, GroupMember};
pub use guardrails::{
    AgentGuardrails, AgentMode, AgentWriteLimits, GuardrailOutcome, LimitAction,
    SetAgentWriteLimitsInput,
};
pub use hooks::{
    is_sensitive_auth_kind, next_cron_time, scrub_sensitive_invocation_payload, validate_cron_expr,
    Action, ActionScope, ActionSummary, AiHandlerConfig, AiHandlerMode, BeforeHookDecision,
    CreateActionInput, CreateHookInput, CreateScheduleInput, CreateWorkerInput, CreatedWorker,
    ExecutionMode, FailurePolicy, Hook, HookEvent, HookSummary, HookTokenMeta, Invocation,
    InvocationStatus, ListInvocationsParams, OutboxEventContext, Schedule, ScheduleTargetKind,
    TokenMode, TransportKind, UpdateActionInput, UpdateHookInput, UpdateScheduleInput,
    UpdateWorkerInput, Worker, DEFAULT_INVOCATION_PRUNE_BATCH, DEFAULT_INVOCATION_RETENTION_SECS,
    DEFAULT_MAX_TRIGGER_DEPTH, HARD_MAX_TRIGGER_DEPTH,
    REDACTED_SECRET_PLACEHOLDER,
};
pub use manifest::{
    expand_env_vars, parse_manifest, render_mcp_prompt, serialize_manifest_yaml,
    ApplyBlueprintResult, AuthManifest, BlueprintMeta, BlueprintPlan, BlueprintRecord,
    ConflictKind, DeleteBlueprintResult, GroupManifest, GroupMemberManifest, GroupMemberSpec,
    ManagedResourceEntry, ManifestV1, McpPrompt, McpPromptArg, McpPromptManifest,
    MintedCredential, PlanAction, PlanConflict, PlanItem, PlanOptions, ScheduleManifest,
    SecurityWarning, SiteMount, SiteSpec,
};
pub use operations::Operation;
pub use paths::{
    parse_collection_path, parse_resource_path, ParentQuery, ParsedCollectionPath,
    ParsedResourcePath, MAX_COLLECTION_DEPTH,
};
pub use policy::{
    ActorContext, ActorKind, ApprovePolicy, ClientKind, CollectionPolicy, Decision,
    DefaultPosture, FieldPolicy, PolicyExplainResult, PolicyExplainStep, VerbPolicy,
};
pub use proposals::{
    AppliedChange, ApproveProposalOptions, CreateProposalInput, Proposal, ProposalChange,
    ProposalComment, ProposalDetail, ReviseProposalInput,
};
pub use schema::{users_collection, validate_collection_spec, Collection, Field, Kind};
pub use search::SearchHit;
pub use store::{ListParams, ListResult, OutboxObserver, Resource, Revision, Store, UndoReport};

/// Extension hook notified whenever dynamic collection schemas change.
pub trait SchemaObserver: Send + Sync {
    fn on_schema_change(&self);
}
