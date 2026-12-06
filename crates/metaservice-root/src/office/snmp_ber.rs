//! Pure Rust ASN.1 BER codec for SNMP v2c (`RootCore/Office/SnmpBer.swift`).

pub const TAG_INTEGER: u8 = 0x02;
pub const TAG_OCTET_STRING: u8 = 0x04;
pub const TAG_NULL: u8 = 0x05;
pub const TAG_OID: u8 = 0x06;
pub const TAG_SEQUENCE: u8 = 0x30;
pub const TAG_COUNTER32: u8 = 0x41;
pub const TAG_GAUGE32: u8 = 0x42;
pub const TAG_TIMETICKS: u8 = 0x43;
pub const TAG_COUNTER64: u8 = 0x46;
pub const TAG_NO_SUCH_OBJECT: u8 = 0x80;
pub const TAG_NO_SUCH_INSTANCE: u8 = 0x81;
pub const TAG_END_OF_MIB_VIEW: u8 = 0x82;
pub const TAG_GET_REQUEST: u8 = 0xA0;
pub const TAG_GET_NEXT_REQUEST: u8 = 0xA1;
pub const TAG_GET_RESPONSE: u8 = 0xA2;

const MAX_OID_ARCS: usize = 128;
const MAX_LEN_BYTES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BerError {
    Truncated,
    InvalidLength,
    UnexpectedTag,
    InvalidOid,
    Overflow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BerTlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
}

pub fn encode_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 5 + value.len());
    out.push(tag);
    encode_length(value.len(), &mut out);
    out.extend_from_slice(value);
    out
}

pub fn encode_length(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
        return;
    }
    let bytes = len.to_be_bytes();
    let first = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
    let count = bytes.len() - first;
    out.push(0x80 | (count as u8));
    out.extend_from_slice(&bytes[first..]);
}

pub fn decode_tlv(input: &[u8]) -> Result<(BerTlv<'_>, &[u8]), BerError> {
    let (&tag, rest) = input.split_first().ok_or(BerError::Truncated)?;
    let (len, rest) = decode_length(rest)?;
    if rest.len() < len {
        return Err(BerError::Truncated);
    }
    let (value, tail) = rest.split_at(len);
    Ok((BerTlv { tag, value }, tail))
}

fn decode_length(input: &[u8]) -> Result<(usize, &[u8]), BerError> {
    let (&first, rest) = input.split_first().ok_or(BerError::Truncated)?;
    if first < 0x80 {
        return Ok((usize::from(first), rest));
    }
    let count = usize::from(first & 0x7F);
    if count == 0 || count > MAX_LEN_BYTES || rest.len() < count {
        return Err(BerError::InvalidLength);
    }
    let (len_bytes, tail) = rest.split_at(count);
    let mut len: usize = 0;
    for &b in len_bytes {
        len = (len << 8) | usize::from(b);
    }
    Ok((len, tail))
}

pub fn encode_integer(value: i64) -> Vec<u8> {
    let raw = value.to_be_bytes();
    let mut start = 0;
    while start < raw.len() - 1 {
        let redundant_zero = raw[start] == 0x00 && (raw[start + 1] & 0x80) == 0;
        let redundant_ff = raw[start] == 0xFF && (raw[start + 1] & 0x80) != 0;
        if !redundant_zero && !redundant_ff {
            break;
        }
        start += 1;
    }
    encode_tlv(TAG_INTEGER, &raw[start..])
}

pub fn decode_integer(value: &[u8]) -> Result<i64, BerError> {
    if value.is_empty() || value.len() > 8 {
        return Err(BerError::Overflow);
    }
    let sign = if (value[0] & 0x80) != 0 { -1_i64 } else { 0_i64 };
    let mut acc = sign;
    for &b in value {
        acc = (acc << 8) | i64::from(b);
    }
    Ok(acc)
}

pub fn encode_uint(tag: u8, value: u64) -> Vec<u8> {
    let raw = value.to_be_bytes();
    let first = raw.iter().position(|&b| b != 0).unwrap_or(raw.len() - 1);
    let slice = &raw[first..];
    if (slice[0] & 0x80) != 0 {
        let mut padded = Vec::with_capacity(slice.len() + 1);
        padded.push(0x00);
        padded.extend_from_slice(slice);
        return encode_tlv(tag, &padded);
    }
    encode_tlv(tag, slice)
}

pub fn decode_uint(value: &[u8]) -> Result<u64, BerError> {
    if value.is_empty() {
        return Err(BerError::Truncated);
    }
    let trimmed = if value.len() > 1 && value[0] == 0x00 { &value[1..] } else { value };
    if trimmed.len() > 8 {
        return Err(BerError::Overflow);
    }
    let mut acc: u64 = 0;
    for &b in trimmed {
        acc = (acc << 8) | u64::from(b);
    }
    Ok(acc)
}

pub fn encode_octet_string(bytes: &[u8]) -> Vec<u8> {
    encode_tlv(TAG_OCTET_STRING, bytes)
}

pub fn encode_null() -> Vec<u8> {
    vec![TAG_NULL, 0x00]
}

pub fn encode_oid(arcs: &[u32]) -> Result<Vec<u8>, BerError> {
    if arcs.len() < 2 || arcs.len() > MAX_OID_ARCS || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
        return Err(BerError::InvalidOid);
    }
    let mut body = Vec::with_capacity(arcs.len() * 2);
    body.push((arcs[0] * 40 + arcs[1]) as u8);
    for &arc in &arcs[2..] {
        encode_base128(arc, &mut body);
    }
    Ok(encode_tlv(TAG_OID, &body))
}

fn encode_base128(mut value: u32, out: &mut Vec<u8>) {
    let mut buf = [0u8; 5];
    let mut idx = 4;
    buf[idx] = (value & 0x7F) as u8;
    value >>= 7;
    while value > 0 {
        idx -= 1;
        buf[idx] = ((value & 0x7F) as u8) | 0x80;
        value >>= 7;
    }
    out.extend_from_slice(&buf[idx..]);
}

pub fn decode_oid(value: &[u8]) -> Result<Vec<u32>, BerError> {
    let (&first, mut rest) = value.split_first().ok_or(BerError::InvalidOid)?;
    let first_u32 = u32::from(first);
    let (a, b) = if first_u32 < 40 {
        (0, first_u32)
    } else if first_u32 < 80 {
        (1, first_u32 - 40)
    } else {
        (2, first_u32 - 80)
    };
    let mut arcs = vec![a, b];
    while !rest.is_empty() {
        if arcs.len() >= MAX_OID_ARCS {
            return Err(BerError::InvalidOid);
        }
        let (arc, tail) = decode_base128(rest)?;
        arcs.push(arc);
        rest = tail;
    }
    Ok(arcs)
}

fn decode_base128(input: &[u8]) -> Result<(u32, &[u8]), BerError> {
    let mut acc: u32 = 0;
    for (i, &byte) in input.iter().enumerate() {
        acc = acc.checked_shl(7).ok_or(BerError::Overflow)? | u32::from(byte & 0x7F);
        if (byte & 0x80) == 0 {
            return Ok((acc, &input[i + 1..]));
        }
    }
    Err(BerError::Truncated)
}
