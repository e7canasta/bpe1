//! Adapter: SceneFrame or ClinicalSignalFrame → SceneContext.

mod scene;
mod signal;

pub use scene::populate_context;
pub use signal::populate_context_from_signals;
