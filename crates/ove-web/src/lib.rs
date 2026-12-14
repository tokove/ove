pub mod host;
pub mod lifecycle;
pub mod platform;

pub use host::{CompletedNavigation, WebNavSnapshot, WebSurfaceHost};
pub use lifecycle::{
    InitResolution, LifecycleTracker, WebLifecycleCoordinator, WebLifecycleMetrics,
};
pub use ove_core::search::normalize_address_bar_url;
