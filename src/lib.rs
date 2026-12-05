//! realworld — Stage 1 authoritative persistent world runtime.
//!
//! Public surface is intentionally small and trusted-host only. There is no
//! generic model-writable mutation API and no way for callers to submit SQL.

#![recursion_limit = "256"]

#[cfg(all(feature = "test-authority", feature = "live-model"))]
compile_error!("test-authority cannot be combined with live-model");

mod autonomy_requests;
mod domain;
mod fault;
mod genesis;
pub mod implementation_manifest;
mod mind;
mod mock;
mod mock_runtime;
mod observation;
mod retrieval;
mod runtime;
mod scheduler;
mod storage;
mod summary;
mod view;
mod wire;
mod world_administration;

mod action;
mod actor_request;
mod actor_response;
mod authority_fence;
mod authority_registry;
pub mod bundle;
pub mod bundle_import;
pub mod evidence_verifier;
// Retain the original module identities for registered library test cases.
// Active callers use the responsibility-based re-exports below.
#[path = "provider_admission_ledger.rs"]
pub mod g2_admission;
#[path = "controlled_intervention_fixture.rs"]
pub mod g3_c0_offline;
#[path = "three_branch_study.rs"]
pub mod g3_c1_offline;
mod open_context;
mod open_context_envelope;
mod open_domain;
mod open_execution;
mod open_execution_mock;
mod open_execution_prompt;
mod open_gateway;
mod open_jobs;
mod open_migration;
mod open_narration;
mod open_observation;
mod open_pack;
pub(crate) mod open_reducer;
mod open_registry;
mod open_research;
mod open_runtime;
mod open_semantics;
mod open_storage;
mod open_study;
mod open_trusted;
mod open_wire;
mod product_actor_step;
pub mod product_demo;
pub mod product_mind;
pub mod product_view;
pub(crate) mod product_wire;
pub mod product_world;
pub mod provider;
pub mod provider_fake;
pub mod provider_http;
pub mod provider_live_admission;
pub mod research_context;
pub mod research_domain;
pub mod research_host;
pub mod research_mind;
pub mod research_multinpc;
#[cfg(feature = "r1-research-pilot")]
pub mod research_pilot;
pub mod research_scheduler;
pub(crate) mod research_store;
pub mod study_analysis;
pub mod study_gate;
pub mod study_materials;
pub mod study_runner;
pub mod trusted_single_send;

pub use action::{
    Action, ActionIntent, ActionResult, ActionStep, ActionStepResult, ActionWorkflowRecord,
    Statement,
};
pub use authority_fence::{AuthorityFence, AuthorityToken, acquire_fences};
pub use authority_registry::{
    AUTHORITY_REGISTRY_VERSION, ActivationReceipt, AuthorityBootstrap, AuthorityKey,
    AuthorityRegistry, AuthorityState, DestinationBootstrap, DestinationOffer, DestinationState,
    FencePurpose, LocalWriterState, ProbeImportReadback, ProbeImportRecord, ProbeStatus,
    SourcePauseProbe, SourceSealReceipt, TransferBinding, TransferEvidence, TransferGrant,
    TransferOperationRecord, TransferPhase, TransitionReceipt, TransitionRequest, WriterControl,
};
pub use autonomy_requests::{BAutonomyReport, BOpportunitySpec, BPlanSpec, BPlanStep};
pub use autonomy_requests::{
    BAutonomyReport as AutonomyReport, BOpportunitySpec as DecisionOpportunitySpec,
    BPlanSpec as GoalPlanSpec, BPlanStep as GoalPlanStep,
};
pub use domain::SummaryRecord;
pub use g2_admission as provider_admission_ledger;
pub use g3_c0_offline as controlled_intervention_fixture;
pub use g3_c1_offline as three_branch_study;
pub use mind::{MindInput, MindReceiptInput};
pub use mock::{MockEffect, MockScenario, MockTaskSpec, TickOutcome};
pub use observation::{
    BarrierChoice, NarrationRequest, NarrationResult, ObservationEnvelope, ObservationFeed,
    ObservationPointKind, StepBudget, StepOutcome,
};
pub use open_context::{AuthorizedContextBuilder, OpenRole, SealedRoleContext, TrustedJobBinding};
pub use open_context_envelope::{
    HOST_CONTEXT_ENVELOPE_VERSION, HostContextBuilder, HostContextEnvelopeV1, HostContextPlan,
    HostContextSourceRecord,
};
pub use open_domain::{
    AcceptedOpenEventRef, LegacyAnchor, OPEN_REDUCER_VERSION, OpenAcceptedChange,
    OpenAcceptedEvent, OpenEntity, OpenFact, OpenPrecedent, OpenProjection, OpenReplayState,
    OpenUtterance, OpenVisibilityReceipt,
};
pub use open_execution::{
    CompletionDisposition, CompletionReceipt, EXPERIMENT_PROTOCOL_VERSION, ExecutionClockSample,
    ExecutionFaultPoint, JobCommand, JobSnapshot, MOCK_PROMPT_VERSION, MOCK_PURPOSE,
    MOCK_RESPONSE_CONTRACT_VERSION, MockCallRequest, MockCompletion, MockCompletionOutcome,
    MockExecutionPolicy, MockRequestPayload, MockRunSpec, MockScript, MockScriptDelivery,
    MockScriptEntry, MockUsage, RunSnapshot, RunState, ScheduledMockCompletion, StopReason,
};
pub use open_execution_mock::{ManualExecutionClock, ScriptedExecutionAdapter};
pub use open_execution_prompt::build_mock_request;
pub use open_gateway::{OpenModelAdapter, OpenModelResult, ScriptedOpenAdapter};
pub use open_jobs::{AttemptBinding, OpenJobRecord, OpenJobStore};
pub use open_migration::LegacyMigrator;
pub use open_narration::NarrativeDraft as NarrationDraft;
pub use open_narration::{DisplayPayload, NarrationGate, NarrativeDraft, SafeNarrationGate};
pub use open_observation::{AuthorizedObservation, OPEN_OBSERVATION_SCHEMA_VERSION};
pub use open_pack::{InMemoryWorldPackReader, WorldPackReader, WorldPackSnapshot, WorldRule};
pub use open_reducer::{DeterministicOpenReplay, OpenReplay};
pub use open_registry::{ExternalBranchRegistry, OPEN_REGISTRY_VERSION, RegistryState};
pub use open_research::{ResearchCommitRequest, ResearchMindUpdate};
pub use open_runtime::{
    MockExecutionHost, OpenRuntime, OpenSubmission, OpenSubmissionStatus, ProviderCommitFault,
};
pub use open_semantics::{AdmissionDecision, OpenValidator, ValidatedOpenChanges};
pub use open_storage::{OpenCommitter, OpenFaultPoint, OpenStore};
pub use open_study::{
    BlindRatingRow, RatingAdjudication, STUDY_PROTOCOL_VERSION, StudyBlock, StudyEvidenceRecord,
    StudyGateReport, StudyGateResult, StudyManifestV1, StudyMaterial, StudyParameters,
    StudyPrerequisite, StudyTraceBundleV1, StudyTraceRow, validate_study_plan,
    validate_trace_bundle,
};
pub use open_trusted::{
    DependencyCertificate, DependencyRelation, OPEN_TRUSTED_BATCH_VERSION,
    OPEN_TRUSTED_ORDER_VERSION, TrustedDispatchSetDraft, TrustedDispatchSetSeal,
    TrustedReadOnlyAcceptance, TrustedReadOnlyResult,
};
pub use open_wire::{
    OPEN_SCHEMA_VERSION, OpenCandidateKind, OpenChange, OpenDisposition, OpenObject,
    OpenObjectKind, OpenProposal,
};
pub use provider::{
    ApprovalLimits, CancellationToken, LiveApproval, ModelRequest, ModelTransport,
    ProviderInvocationContext, ProviderLimits, ProviderPermit, ProviderProfile, ProviderResult,
    ProviderSendReservation, ProviderUsage,
};
pub use provider_live_admission as g2_live_admission;
pub use research_domain::{
    BranchRef, CheckpointRef, PendingCall, ProviderCommitTicket, ResearchHead, ResearchPauseAck,
    ResearchRecord, ResearchRole, ResearchRunOutcome, ResearchWorldPack, RoleOutcome, RoleOutput,
};
pub use research_host::{ResearchHost, RunBound};
pub use retrieval::{
    EvidenceReference, RETRIEVAL_SCHEMA_VERSION, RETRIEVAL_VERSION, RetrievalHit, RetrievalRequest,
    RetrievalResponse, RetrievalTarget,
};
pub use runtime::{ReadOnlyRuntime, Runtime};
pub use summary::{SUMMARY_VERSION, SummaryInput};
pub use trusted_single_send::{
    OwnerAuthority, OwnerCapabilityPayload, SignedOwnerCapability, TrustedSendLedgerEntry,
    TrustedSendReservation, TrustedSingleSendScope, VerifiedOwnerCapability,
};
pub use view::{
    ActorView, AffectView, AuthorizedView, BeliefView, ControlView, GoalView, IdentityView,
    MemoryView, PerceivedItemView, PersonalityView, QueryRequest, QueryTarget, ReceiptView,
    RelationshipView, ResearchView, StrategyView, SummaryView, WorldFactView,
};
pub use wire::{canonical_json, parse_counter, parse_json_strict};
pub use world_administration::{
    AdminDraft, AdminInterventionAudit, BranchRegistryRecord, BranchRewriteAck, BranchRewriteSpec,
    CheckpointRecord, ConfigPatch, ConfigRevision, InterventionEffect,
};

pub const LEGACY_PROTOCOL_VERSION: &str = "r1.protocol/0.1";
pub const WP2_PROTOCOL_VERSION: &str = "wp2.protocol/0.1";
pub const WP2C_PROTOCOL_VERSION: &str = "wp2c.protocol/0.1";
pub const WP3_PROTOCOL_VERSION: &str = "wp3.protocol/0.1";
pub const WP3_REDUCER_VERSION: &str = "wp3.reducer/0.1";
pub const WP3_SCHEDULER_VERSION: &str = "wp3.scheduler/0.1";
pub const WP3A2_PROTOCOL_VERSION: &str = "wp3a2.protocol/0.1";
pub const WP3A2_REDUCER_VERSION: &str = "wp3a2.reducer/0.1";
pub const WP3A2_SCHEDULER_VERSION: &str = "wp3a2.scheduler/0.1";
pub const WP3A3_PROTOCOL_VERSION: &str = "wp3a3.protocol/0.1";
pub const WP3A3_REDUCER_VERSION: &str = "wp3a3.reducer/0.1";
pub const WP3A3_SCHEDULER_VERSION: &str = "wp3a3.scheduler/0.1";
pub const WP3A3_TIE_BREAK_VERSION: &str = "wp3a3.tie-break/0.1";
pub const WP3B_PROTOCOL_VERSION: &str = "wp3b.protocol/0.1";
pub const WP3B_REDUCER_VERSION: &str = "wp3b.reducer/0.1";
pub const WP3B_SCHEDULER_VERSION: &str = "wp3b.scheduler/0.1";
pub const WP3C_PROTOCOL_VERSION: &str = "wp3c.protocol/0.1";
pub const WP3C_REDUCER_VERSION: &str = "wp3c.reducer/0.1";
pub const WP3C_SCHEDULER_VERSION: &str = "wp3c.scheduler/0.1";
pub const WP2C_OBSERVATION_VERSION: &str = "wp2c.observation/0.1";
pub const WP2_RETRIEVAL_VERSION: &str = "wp2.retrieval/0.2";

pub(crate) fn supports_cancellation(version: &str) -> bool {
    matches!(
        version,
        WP3_PROTOCOL_VERSION
            | WP3A2_PROTOCOL_VERSION
            | WP3A3_PROTOCOL_VERSION
            | WP3B_PROTOCOL_VERSION
            | WP3C_PROTOCOL_VERSION
    )
}

// The original workflow protocol predates frontier scheduling. Later versions
// support workflows too, but must use their own reducer and scheduler IDs.
pub(crate) fn is_workflow_version(version: &str) -> bool {
    version == WP3A2_PROTOCOL_VERSION
}

pub(crate) fn supports_workflows(version: &str) -> bool {
    is_workflow_version(version) || supports_frontier(version)
}

pub(crate) fn supports_frontier(version: &str) -> bool {
    matches!(
        version,
        WP3A3_PROTOCOL_VERSION | WP3B_PROTOCOL_VERSION | WP3C_PROTOCOL_VERSION
    )
}

use std::fmt;

/// Trusted execution binding returned by `Runtime::run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub run_epoch: u64,
    pub writer_generation: u64,
}

/// Read-only status view of the world.
#[derive(Debug, Clone)]
pub struct RunStatus {
    pub head_seq: u64,
    pub sim_time_ms: u64,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub run_state: String,
    pub pause_reason: Option<String>,
}

/// Acknowledgement of an accepted (or idempotently replayed) command.
#[derive(Debug, Clone)]
pub struct Ack {
    pub event_seq: u64,
    pub event_id: String,
    pub task_id: Option<String>,
    pub idempotent_replay: bool,
}

/// Acknowledgement of a pause fence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseAck {
    pub head_seq: u64,
    pub sim_time_ms: u64,
    pub run_epoch: u64,
}

/// Trusted host authentication context. Never deserialized from model JSON.
#[derive(Debug, Clone)]
pub enum AuthContext {
    Npc(String),
    Player,
    ResearcherReadOnly,
    Administrator,
}

/// SQLite transaction injection points used to prove atomicity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    AfterEvent,
    AfterProjection,
    AfterReceipts,
    AfterTasks,
    AfterIdempotency,
    AfterOutbox,
    AfterAdminAudit,
    BranchStageInitAfterCreate,
    BranchStageCreated,
    BranchStageVerified,
    /// Child epoch commit has completed.  R4 proves that no external registry
    /// follow-up is required after this point, so a process kill here is safe.
    ChildEpochCommittedBeforeRegistryFollowup,
    BranchRenameBefore,
    BranchRenameAfter,
    BranchRegistryPublishBefore,
    BranchRegistryPublishAfter,
    BranchAckBefore,
    BranchAckAfter,
}

/// Opaque runtime error carrying only a static, stable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: &'static str,
}

impl Error {
    pub(crate) fn new(code: &'static str) -> Self {
        Error { code }
    }

    /// Construct a stable error for an adapter boundary outside the crate's
    /// internal implementation modules.
    pub fn from_code(code: &'static str) -> Self {
        Self::new(code)
    }

    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for Error {}

/// Convenience alias for the crate result type.
pub type Result<T> = std::result::Result<T, Error>;
