//! SNMP v2c packet codec, OIDs, and counter delta rules (`RootCore/Office/SnmpV2c.swift`, `OfficeRules.swift`).

use super::snmp_ber::{
    decode_integer, decode_oid, decode_tlv, decode_uint, encode_integer, encode_null,
    encode_octet_string, encode_oid, encode_tlv, encode_uint, BerError, TAG_COUNTER32,
    TAG_COUNTER64, TAG_END_OF_MIB_VIEW, TAG_GAUGE32, TAG_GET_NEXT_REQUEST, TAG_GET_REQUEST,
    TAG_GET_RESPONSE, TAG_INTEGER, TAG_NO_SUCH_INSTANCE, TAG_NO_SUCH_OBJECT, TAG_NULL,
    TAG_OCTET_STRING, TAG_OID, TAG_SEQUENCE, TAG_TIMETICKS,
};

pub const SNMP_VERSION_V2C: i64 = 1;
pub const COUNTER32_MODULUS: u64 = 1_u64 << 32;
pub const MAX_BITS_PER_INTERVAL: u64 = 40_000_000_000;
pub const BITS_PER_BYTE: u64 = 8;
pub const MAX_BYTES_PER_INTERVAL: u64 = MAX_BITS_PER_INTERVAL / BITS_PER_BYTE;
pub const MAX_GAP_INTERVALS: i64 = 3;

pub const OID_IF_HC_IN_OCTETS: &[u32] = &[1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 6];
pub const OID_IF_HC_OUT_OCTETS: &[u32] = &[1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 10];
pub const OID_IF_IN_OCTETS: &[u32] = &[1, 3, 6, 1, 2, 1, 2, 2, 1, 10];
pub const OID_IF_OUT_OCTETS: &[u32] = &[1, 3, 6, 1, 2, 1, 2, 2, 1, 16];
pub const OID_IF_DESCR: &[u32] = &[1, 3, 6, 1, 2, 1, 2, 2, 1, 2];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnmpError {
    Timeout,
    AgentError(i64),
    Malformed,
    Transport,
}

impl From<BerError> for SnmpError {
    fn from(_: BerError) -> Self {
        Self::Malformed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnmpValue {
    Integer(i64),
    OctetString(Vec<u8>),
    Null,
    Oid(Vec<u32>),
    Counter32(u64),
    Gauge32(u64),
    TimeTicks(u64),
    Counter64(u64),
    NoSuchObject,
    NoSuchInstance,
    EndOfMibView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarBind {
    pub oid: Vec<u32>,
    pub value: SnmpValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpResponse {
    pub request_id: i64,
    pub error_status: i64,
    pub error_index: i64,
    pub varbinds: Vec<VarBind>,
}

pub fn instance_oid(base: &[u32], index: u32) -> Vec<u32> {
    let mut oid = Vec::with_capacity(base.len() + 1);
    oid.extend_from_slice(base);
    oid.push(index);
    oid
}

pub fn encode_get_request(community: &str, request_id: i64, oids: &[Vec<u32>]) -> Result<Vec<u8>, SnmpError> {
    encode_pdu_request(TAG_GET_REQUEST, community, request_id, oids)
}

pub fn encode_get_next_request(community: &str, request_id: i64, oids: &[Vec<u32>]) -> Result<Vec<u8>, SnmpError> {
    encode_pdu_request(TAG_GET_NEXT_REQUEST, community, request_id, oids)
}

fn encode_pdu_request(
    pdu_tag: u8,
    community: &str,
    request_id: i64,
    oids: &[Vec<u32>],
) -> Result<Vec<u8>, SnmpError> {
    let mut vb_list = Vec::new();
    for oid in oids {
        let mut vb = encode_oid(oid)?;
        vb.extend_from_slice(&encode_null());
        vb_list.extend_from_slice(&encode_tlv(TAG_SEQUENCE, &vb));
    }
    let mut pdu = Vec::new();
    pdu.extend_from_slice(&encode_integer(request_id));
    pdu.extend_from_slice(&encode_integer(0));
    pdu.extend_from_slice(&encode_integer(0));
    pdu.extend_from_slice(&encode_tlv(TAG_SEQUENCE, &vb_list));

    let mut msg = Vec::new();
    msg.extend_from_slice(&encode_integer(SNMP_VERSION_V2C));
    msg.extend_from_slice(&encode_octet_string(community.as_bytes()));
    msg.extend_from_slice(&encode_tlv(pdu_tag, &pdu));
    Ok(encode_tlv(TAG_SEQUENCE, &msg))
}

pub fn encode_get_response(
    community: &str,
    request_id: i64,
    error_status: i64,
    varbinds: &[VarBind],
) -> Result<Vec<u8>, SnmpError> {
    let mut vb_list = Vec::new();
    for vb in varbinds {
        let mut item = encode_oid(&vb.oid)?;
        item.extend_from_slice(&encode_value(&vb.value)?);
        vb_list.extend_from_slice(&encode_tlv(TAG_SEQUENCE, &item));
    }
    let mut pdu = Vec::new();
    pdu.extend_from_slice(&encode_integer(request_id));
    pdu.extend_from_slice(&encode_integer(error_status));
    pdu.extend_from_slice(&encode_integer(0));
    pdu.extend_from_slice(&encode_tlv(TAG_SEQUENCE, &vb_list));

    let mut msg = Vec::new();
    msg.extend_from_slice(&encode_integer(SNMP_VERSION_V2C));
    msg.extend_from_slice(&encode_octet_string(community.as_bytes()));
    msg.extend_from_slice(&encode_tlv(TAG_GET_RESPONSE, &pdu));
    Ok(encode_tlv(TAG_SEQUENCE, &msg))
}

fn encode_value(value: &SnmpValue) -> Result<Vec<u8>, SnmpError> {
    match value {
        SnmpValue::Integer(n) => Ok(encode_integer(*n)),
        SnmpValue::OctetString(b) => Ok(encode_octet_string(b)),
        SnmpValue::Null => Ok(encode_null()),
        SnmpValue::Oid(o) => Ok(encode_oid(o)?),
        SnmpValue::Counter32(n) => Ok(encode_uint(TAG_COUNTER32, *n)),
        SnmpValue::Gauge32(n) => Ok(encode_uint(TAG_GAUGE32, *n)),
        SnmpValue::TimeTicks(n) => Ok(encode_uint(TAG_TIMETICKS, *n)),
        SnmpValue::Counter64(n) => Ok(encode_uint(TAG_COUNTER64, *n)),
        SnmpValue::NoSuchObject => Ok(encode_tlv(TAG_NO_SUCH_OBJECT, &[])),
        SnmpValue::NoSuchInstance => Ok(encode_tlv(TAG_NO_SUCH_INSTANCE, &[])),
        SnmpValue::EndOfMibView => Ok(encode_tlv(TAG_END_OF_MIB_VIEW, &[])),
    }
}

pub fn decode_response(packet: &[u8]) -> Result<SnmpResponse, SnmpError> {
    let (outer, _) = decode_tlv(packet)?;
    if outer.tag != TAG_SEQUENCE {
        return Err(SnmpError::Malformed);
    }
    let (ver, rest) = decode_tlv(outer.value)?;
    if ver.tag != TAG_INTEGER || decode_integer(ver.value)? != SNMP_VERSION_V2C {
        return Err(SnmpError::Malformed);
    }
    let (comm, rest) = decode_tlv(rest)?;
    if comm.tag != TAG_OCTET_STRING {
        return Err(SnmpError::Malformed);
    }
    let (pdu, _) = decode_tlv(rest)?;
    if pdu.tag != TAG_GET_RESPONSE {
        return Err(SnmpError::Malformed);
    }
    let (req_tlv, rest) = decode_tlv(pdu.value)?;
    let (err_tlv, rest) = decode_tlv(rest)?;
    let (idx_tlv, rest) = decode_tlv(rest)?;
    let (vbs_tlv, _) = decode_tlv(rest)?;
    if vbs_tlv.tag != TAG_SEQUENCE {
        return Err(SnmpError::Malformed);
    }
    let request_id = decode_integer(req_tlv.value)?;
    let error_status = decode_integer(err_tlv.value)?;
    let error_index = decode_integer(idx_tlv.value)?;
    let mut varbinds = Vec::new();
    let mut cursor = vbs_tlv.value;
    while !cursor.is_empty() {
        let (vb_tlv, tail) = decode_tlv(cursor)?;
        if vb_tlv.tag != TAG_SEQUENCE {
            return Err(SnmpError::Malformed);
        }
        let (oid_tlv, val_rest) = decode_tlv(vb_tlv.value)?;
        if oid_tlv.tag != TAG_OID {
            return Err(SnmpError::Malformed);
        }
        let (val_tlv, _) = decode_tlv(val_rest)?;
        varbinds.push(VarBind {
            oid: decode_oid(oid_tlv.value)?,
            value: decode_value(val_tlv.tag, val_tlv.value)?,
        });
        cursor = tail;
    }
    Ok(SnmpResponse { request_id, error_status, error_index, varbinds })
}

fn decode_value(tag: u8, value: &[u8]) -> Result<SnmpValue, SnmpError> {
    match tag {
        TAG_INTEGER => Ok(SnmpValue::Integer(decode_integer(value)?)),
        TAG_OCTET_STRING => Ok(SnmpValue::OctetString(value.to_vec())),
        TAG_NULL => Ok(SnmpValue::Null),
        TAG_OID => Ok(SnmpValue::Oid(decode_oid(value)?)),
        TAG_COUNTER32 => Ok(SnmpValue::Counter32(decode_uint(value)?)),
        TAG_GAUGE32 => Ok(SnmpValue::Gauge32(decode_uint(value)?)),
        TAG_TIMETICKS => Ok(SnmpValue::TimeTicks(decode_uint(value)?)),
        TAG_COUNTER64 => Ok(SnmpValue::Counter64(decode_uint(value)?)),
        TAG_NO_SUCH_OBJECT => Ok(SnmpValue::NoSuchObject),
        TAG_NO_SUCH_INSTANCE => Ok(SnmpValue::NoSuchInstance),
        TAG_END_OF_MIB_VIEW => Ok(SnmpValue::EndOfMibView),
        _ => Err(SnmpError::Malformed),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfficeCounter {
    pub value: u64,
    pub wide: bool,
}

/// Computes bytes moved between two counter readings:
/// - handles 32-bit wrap (`2^32 - prev + now`),
/// - drops 64-bit resets (`now < prev`),
/// - drops spikes above 40 Gbps (`MAX_BYTES_PER_INTERVAL`),
/// - never compares 32-bit with 64-bit.
pub fn counter_delta_bytes(previous: Option<OfficeCounter>, now: OfficeCounter) -> Option<u64> {
    let prev = previous?;
    if prev.wide != now.wide {
        return None;
    }
    let delta = if now.value >= prev.value {
        now.value - prev.value
    } else if !now.wide {
        COUNTER32_MODULUS - prev.value + now.value
    } else {
        return None;
    };
    (delta <= MAX_BYTES_PER_INTERVAL).then_some(delta)
}
