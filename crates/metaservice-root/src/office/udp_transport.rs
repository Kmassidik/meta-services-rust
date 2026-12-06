//! Async UDP transport for SNMP v2c (`Root/Office/UdpSnmpTransport.swift`).
//!
//! Port 161, 2s timeout, request-id matching.

use super::snmp_v2c::{
    decode_response, encode_get_next_request, encode_get_request, instance_oid, OfficeCounter,
    SnmpError, SnmpResponse, SnmpValue, OID_IF_DESCR, OID_IF_HC_IN_OCTETS, OID_IF_HC_OUT_OCTETS,
    OID_IF_IN_OCTETS, OID_IF_OUT_OCTETS,
};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;
use tokio::net::UdpSocket;

pub const SNMP_PORT: u16 = 161;
pub const SNMP_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_WALK_ENTRIES: usize = 64;
const MAX_UDP_PACKET: usize = 4096;

static NEXT_REQ_ID: AtomicI64 = AtomicI64::new(1);

fn next_request_id() -> i64 {
    let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    (id & 0x7FFF_FFFF).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfficeCounterPair {
    pub in_counter: OfficeCounter,
    pub out_counter: OfficeCounter,
}

#[derive(Debug, Clone)]
pub struct UdpSnmpTransport {
    port: u16,
    timeout: Duration,
}

impl Default for UdpSnmpTransport {
    fn default() -> Self {
        Self { port: SNMP_PORT, timeout: SNMP_TIMEOUT }
    }
}

impl UdpSnmpTransport {
    pub fn new(port: u16, timeout: Duration) -> Self {
        Self { port, timeout }
    }

    pub async fn exchange(&self, host: &str, packet: &[u8], expected_id: i64) -> Result<SnmpResponse, SnmpError> {
        let socket = UdpSocket::bind("0.0.0.0:0").await.map_err(|_| SnmpError::Transport)?;
        let target = format!("{host}:{}", self.port);
        socket.connect(&target).await.map_err(|_| SnmpError::Transport)?;
        socket.send(packet).await.map_err(|_| SnmpError::Transport)?;
        let mut buf = vec![0u8; MAX_UDP_PACKET];
        let len = tokio::time::timeout(self.timeout, socket.recv(&mut buf))
            .await
            .map_err(|_| SnmpError::Timeout)?
            .map_err(|_| SnmpError::Transport)?;
        let resp = decode_response(&buf[..len])?;
        if resp.request_id != expected_id {
            return Err(SnmpError::Malformed);
        }
        if resp.error_status != 0 {
            return Err(SnmpError::AgentError(resp.error_status));
        }
        Ok(resp)
    }

    /// Reads 64-bit `ifHCInOctets`/`ifHCOutOctets` with per-index 32-bit `ifInOctets`/`ifOutOctets` fallback.
    pub async fn read_wan_counters(
        &self,
        host: &str,
        community: &str,
        index: u32,
    ) -> Result<OfficeCounterPair, SnmpError> {
        let hc_oids = vec![
            instance_oid(OID_IF_HC_IN_OCTETS, index),
            instance_oid(OID_IF_HC_OUT_OCTETS, index),
        ];
        let req_id = next_request_id();
        let pkt = encode_get_request(community, req_id, &hc_oids)?;
        if let Ok(resp) = self.exchange(host, &pkt, req_id).await {
            if let Some(pair) = extract_counter_pair(&resp, true) {
                return Ok(pair);
            }
        }
        let low_oids = vec![
            instance_oid(OID_IF_IN_OCTETS, index),
            instance_oid(OID_IF_OUT_OCTETS, index),
        ];
        let req_id = next_request_id();
        let pkt = encode_get_request(community, req_id, &low_oids)?;
        let resp = self.exchange(host, &pkt, req_id).await?;
        extract_counter_pair(&resp, false).ok_or(SnmpError::Malformed)
    }

    /// Walks `ifDescr` up to `MAX_WALK_ENTRIES` to discover `(index, name)` pairs.
    pub async fn walk_interfaces(
        &self,
        host: &str,
        community: &str,
    ) -> Result<Vec<(i64, String)>, SnmpError> {
        let mut current = OID_IF_DESCR.to_vec();
        let mut results = Vec::new();
        for _ in 0..MAX_WALK_ENTRIES {
            let req_id = next_request_id();
            let pkt = encode_get_next_request(community, req_id, &[current.clone()])?;
            let resp = self.exchange(host, &pkt, req_id).await?;
            let Some(vb) = resp.varbinds.first() else { break };
            if !vb.oid.starts_with(OID_IF_DESCR) || vb.oid.len() <= OID_IF_DESCR.len() {
                break;
            }
            if matches!(vb.value, SnmpValue::EndOfMibView | SnmpValue::NoSuchObject | SnmpValue::NoSuchInstance) {
                break;
            }
            let Some(&idx) = vb.oid.last() else { break };
            let name = match &vb.value {
                SnmpValue::OctetString(b) => String::from_utf8_lossy(b).trim().to_owned(),
                _ => String::new(),
            };
            results.push((i64::from(idx), name));
            current = vb.oid.clone();
        }
        Ok(results)
    }
}

fn extract_counter_pair(resp: &SnmpResponse, wide: bool) -> Option<OfficeCounterPair> {
    let first = resp.varbinds.first()?;
    let second = resp.varbinds.get(1)?;
    let in_val = counter_value(&first.value, wide)?;
    let out_val = counter_value(&second.value, wide)?;
    Some(OfficeCounterPair {
        in_counter: OfficeCounter { value: in_val, wide },
        out_counter: OfficeCounter { value: out_val, wide },
    })
}

fn counter_value(val: &SnmpValue, wide: bool) -> Option<u64> {
    match (wide, val) {
        (true, SnmpValue::Counter64(v)) => Some(*v),
        (false, SnmpValue::Counter32(v)) => Some(*v),
        _ => None,
    }
}
