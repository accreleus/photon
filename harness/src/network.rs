use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("network impairment error: {0}")]
pub struct NetworkFailure(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkControllerClass {
    Noop,
    Synthetic,
    Live,
}

pub trait NetworkController: Send {
    fn class(&self) -> NetworkControllerClass;
    /// Called only after the baseline peer connections and first frame are observed.
    fn apply(&mut self, profile: &NetworkProfile) -> Result<(), NetworkFailure>;
    fn clear(&mut self) -> Result<(), NetworkFailure>;
}

#[derive(Debug, Default)]
pub struct NoopNetworkController {
    pub applications: usize,
    pub clears: usize,
}

impl NetworkController for NoopNetworkController {
    fn class(&self) -> NetworkControllerClass {
        NetworkControllerClass::Noop
    }

    fn apply(&mut self, _profile: &NetworkProfile) -> Result<(), NetworkFailure> {
        self.applications += 1;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), NetworkFailure> {
        self.clears += 1;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkProfileKind {
    CleanLan,
    Wifi,
    ImpairedWifi,
    Vpn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkProfile {
    pub kind: NetworkProfileKind,
    pub rtt_ms: u32,
    pub jitter_ms: u32,
    pub random_loss_percent: f32,
    pub burst_loss_ms: u32,
}

impl NetworkProfile {
    pub fn named(kind: NetworkProfileKind) -> Self {
        match kind {
            NetworkProfileKind::CleanLan => Self {
                kind,
                rtt_ms: 2,
                jitter_ms: 0,
                random_loss_percent: 0.0,
                burst_loss_ms: 0,
            },
            NetworkProfileKind::Wifi => Self {
                kind,
                rtt_ms: 20,
                jitter_ms: 5,
                random_loss_percent: 0.1,
                burst_loss_ms: 0,
            },
            NetworkProfileKind::ImpairedWifi => Self {
                kind,
                rtt_ms: 80,
                jitter_ms: 20,
                random_loss_percent: 2.0,
                burst_loss_ms: 250,
            },
            NetworkProfileKind::Vpn => Self {
                kind,
                rtt_ms: 40,
                jitter_ms: 10,
                random_loss_percent: 0.5,
                burst_loss_ms: 100,
            },
        }
    }

    /// Stable arguments consumed by the qnetem adapter; no shell interpolation is needed.
    pub fn qnetem_arguments(&self) -> Vec<String> {
        vec![
            "--rtt-ms".into(),
            self.rtt_ms.to_string(),
            "--jitter-ms".into(),
            self.jitter_ms.to_string(),
            "--loss-percent".into(),
            self.random_loss_percent.to_string(),
            "--burst-ms".into(),
            self.burst_loss_ms.to_string(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_impairment_floor_is_encoded_exactly() {
        let profile = NetworkProfile::named(NetworkProfileKind::ImpairedWifi);
        assert_eq!(profile.rtt_ms, 80);
        assert_eq!(profile.jitter_ms, 20);
        assert_eq!(profile.random_loss_percent, 2.0);
        assert!(profile.burst_loss_ms > 0);
    }
}
