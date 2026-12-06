//! How the parent reaches the Agent of one machine. The dashboard and the Agent client do not care which one is used.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    SshTunnel,
    WireGuard,
}

impl TransportKind {
    pub fn raw_value(&self) -> &'static str {
        match self {
            TransportKind::SshTunnel => "ssh_tunnel",
            TransportKind::WireGuard => "wireguard",
        }
    }
}

/// Times are unix seconds.
#[derive(Debug, Clone, PartialEq)]
pub enum TransportState {
    Connected { since: f64 },
    Offline { reason: String },
}
