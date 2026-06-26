//! # supacode-core
//!
//! Pure, wasm-safe domain layer shared by the Tauri backend and the Leptos
//! frontend. Ported from the Swift `Domain/` and `SupacodeSettingsShared/Models`
//! layers of the original macOS app. No filesystem, process, or network access
//! lives here — only value types and pure logic.

pub mod agent;
pub mod color;
pub mod deeplink;
pub mod grouping;
pub mod ids;
pub mod location;
pub mod names;
pub mod progress;
pub mod remote;
pub mod repository;
pub mod split;
pub mod status;

pub use agent::{AgentActivity, AgentInstance, SkillAgent};
pub use color::RepositoryColor;
pub use deeplink::{parse_deeplink, Deeplink, DeeplinkSettingsSection, WorktreeAction};
pub use grouping::{BucketGrouping, SidebarBucket, SidebarGrouping};
pub use ids::{RepositoryId, WorktreeId};
pub use location::{RepositoryKind, RepositoryLocation, WorktreeLocation};
pub use progress::{
    OpenActionError, PendingWorktree, PendingWorktreeCustomization, WorktreeCreationProgress,
    WorktreeCreationStage, WorktreeLoadingInfo, WorktreeLoadingKind, WorktreeLoadingProgress,
};
pub use remote::RemoteHost;
pub use repository::{Repository, Worktree};
pub use split::{SplitDirection, TerminalSplitMenuDirection};
pub use status::{AgentPresence, WorktreeTaskStatus};
