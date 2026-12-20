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
pub mod ai;
pub mod app;
pub mod app_disk;
pub mod auth;
pub mod auth_v2;
pub mod backup;
pub mod blob;
pub mod device_flow;
pub mod error;
pub mod examples;
pub mod feed;
pub mod filter;
pub mod grants;
pub mod groups;
pub mod hooks;
pub mod ids;
pub mod merge;
pub mod oauth;
pub mod oauth_providers;
pub mod operations;
pub mod policy;
pub mod proposals;
pub mod registry;
pub mod schema;
pub mod search;
pub mod seed;
pub mod share;
pub mod skills;
pub mod steward;
pub mod store;
pub mod timefmt;

pub use access::{ExplainPolicyInput, RecordVerb, VisibilityFilter};
pub use ai::{
    AiAuditEntry, AiSettings, AiUsageDaily, AppAiPolicy, ChatGptAuthStore, ChatGptProfile,
    CloudProviderConfig, LocalProviderConfig, TierAssignment, TierMap,
};
pub use app_disk::AppDiskStatus;
pub use auth::{
    validate_accent_color, validate_emblem, Access, App, AuthEvent, Device, Invite,
    IssueTokenOptions, IssuedToken, OnboardingEvents, OnboardingInvite, OnboardingSession,
    Passkey, Principal, Role, ALLOWED_ACCENT_COLORS, ALLOWED_EMBLEMS, DEFAULT_ACCENT_COLOR,
    DEFAULT_EMBLEM,
};
pub use auth_v2::{
    AuthSettings, AuthSettingsPatch, PublicAuthConfig, SignupMode, Superuser,
    VerificationTokenResult,
};
pub use oauth_providers::{
    CompletedOAuthLogin, ConsumedOAuthState, ExternalUserProfile, OAuthIdentity,
    OAuthProviderConfig, OAuthProviderPublic, StartedOAuthFlow, UpsertOAuthProviderInput,
};
pub use blob::{Blob, BlobDerived};
pub use device_flow::{
    ApproveDeviceInput, DeviceAuthorizationInfo, DeviceAuthorizationStart, DEVICE_GRANT_TYPE,
};
pub use error::{Error, Result};
pub use grants::{CreateGrantInput, Grant, GrantEffect};
pub use groups::{AddGroupMemberInput, CreateGroupInput, Group, GroupMember};
pub use hooks::{
    Action, ActionScope, ActionSummary, BeforeHookDecision, CreateActionInput, CreateHookInput,
    CreateWorkerInput, CreatedWorker, ExecutionMode, FailurePolicy, Hook, HookEvent, HookSummary,
    HookTokenMeta, Invocation, InvocationStatus, ListInvocationsParams, OutboxEventContext,
    TokenMode, TransportKind, UpdateActionInput, UpdateHookInput, UpdateWorkerInput, Worker,
    DEFAULT_MAX_TRIGGER_DEPTH, HARD_MAX_TRIGGER_DEPTH,
};
pub use operations::Operation;
pub use policy::{
    ActorContext, ActorKind, ClientKind, CollectionPolicy, Decision, DefaultPosture, FieldPolicy,
    PolicyExplainResult, PolicyExplainStep, VerbPolicy,
};
pub use proposals::{
    AppliedChange, ApproveProposalOptions, CreateProposalInput, Proposal, ProposalChange,
    ProposalDetail,
};
pub use schema::{
    people_collection, users_collection, validate_collection_spec, Collection, Field, Kind,
};
pub use search::SearchHit;
pub use store::{ListParams, ListResult, OutboxObserver, Resource, Revision, Store, UndoReport};

/// Server edition distinguishing the standalone `homebase` AEP backend from the
/// full `homestead` private software app platform built on top of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edition {
    /// Standalone single-binary AI-native AEP backend (Data UI, OpenAPI, SDK, MCP data tools, brokered AI).
    Homebase,
    /// Full opinionated private software app platform (embeds Homebase + manifests, OXC TSX, QuickJS, Registry, Sandboxes, Guest Surfaces).
    #[default]
    Homestead,
}

impl Edition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Edition::Homebase => "homebase",
            Edition::Homestead => "homestead",
        }
    }

    /// True when the opinionated app platform (bundles, QuickJS runtime, registry, sandboxes, surfaces) is active.
    pub const fn has_apps(self) -> bool {
        matches!(self, Edition::Homestead)
    }
}

/// Extension hook notified whenever dynamic collection schemas change.
pub trait SchemaObserver: Send + Sync {
    fn on_schema_change(&self);
}
