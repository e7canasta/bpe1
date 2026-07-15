//! System mode — lifecycle states for the brain service.

use core::fmt;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
#[non_exhaustive]
pub enum SystemMode {
    #[default]
    Standby,
    Monitoring,
    Alert,
    Degraded,
    Maintenance,
    Shutdown,
}

impl SystemMode {
    #[must_use]
    pub fn can_transition_to(self, target: SystemMode) -> bool {
        use SystemMode::{Alert, Degraded, Maintenance, Monitoring, Shutdown, Standby};
        match self {
            Standby => matches!(target, Monitoring | Maintenance | Shutdown),
            Monitoring => matches!(target, Standby | Alert | Maintenance | Shutdown | Degraded),
            Alert => matches!(target, Monitoring | Maintenance | Shutdown | Degraded),
            Degraded => matches!(target, Monitoring | Maintenance | Shutdown),
            Maintenance => matches!(target, Standby | Shutdown),
            Shutdown => false,
        }
    }
}

impl fmt::Display for SystemMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SystemMode::Standby => "standby",
            SystemMode::Monitoring => "monitoring",
            SystemMode::Alert => "alert",
            SystemMode::Degraded => "degraded",
            SystemMode::Maintenance => "maintenance",
            SystemMode::Shutdown => "shutdown",
        })
    }
}
