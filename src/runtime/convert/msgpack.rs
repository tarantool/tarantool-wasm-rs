use std::io::Cursor;

use anyhow::Result;
use rmpv::Value as RmpvValue;

const MSGPACK_EXT_TIMESTAMP: i8 = -1;
const TARANTOOL_EXT_DATETIME: i8 = 4;

/// Encode an [`rmpv::Value`] into raw MessagePack bytes.
pub fn rmpv_to_msgpack_bytes(value: &RmpvValue) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    rmpv::encode::write_value(&mut buf, value)
        .map_err(|err| anyhow::anyhow!("failed to encode MessagePack: {err}"))?;
    Ok(buf)
}

/// Decode raw MessagePack bytes into an [`rmpv::Value`].
pub fn msgpack_bytes_to_rmpv(bytes: &[u8]) -> Result<RmpvValue> {
    let mut cursor = Cursor::new(bytes);
    rmpv::decode::read_value(&mut cursor)
        .map_err(|err| anyhow::anyhow!("failed to decode MessagePack: {err}"))
}

fn timestamp_ext_to_tarantool_datetime_payload(bytes: &[u8]) -> Result<Vec<u8>> {
    let (secs, nsec) = match bytes.len() {
        // timestamp32: 32-bit unsigned seconds (big-endian)
        4 => {
            let mut sec = [0_u8; 4];
            sec.copy_from_slice(bytes);
            (u32::from_be_bytes(sec) as i64, 0_u32)
        }
        // timestamp64: 30-bit nanoseconds + 34-bit unsigned seconds (big-endian)
        8 => {
            let mut raw = [0_u8; 8];
            raw.copy_from_slice(bytes);
            let packed = u64::from_be_bytes(raw);
            let nsec = (packed >> 34) as u32;
            let secs = (packed & ((1_u64 << 34) - 1)) as i64;
            (secs, nsec)
        }
        // timestamp96: 32-bit nanoseconds + 64-bit signed seconds (big-endian)
        12 => {
            let mut nsec_bytes = [0_u8; 4];
            nsec_bytes.copy_from_slice(&bytes[0..4]);
            let mut sec_bytes = [0_u8; 8];
            sec_bytes.copy_from_slice(&bytes[4..12]);
            (
                i64::from_be_bytes(sec_bytes),
                u32::from_be_bytes(nsec_bytes),
            )
        }
        len => {
            return Err(anyhow::anyhow!(
                "unsupported MsgPack timestamp payload length: {len}"
            ));
        }
    };

    if nsec >= 1_000_000_000 {
        return Err(anyhow::anyhow!(
            "invalid MsgPack timestamp nanoseconds value: {nsec}"
        ));
    }

    if nsec == 0 {
        return Ok(secs.to_le_bytes().to_vec());
    }

    let mut payload = vec![0_u8; 16];
    payload[0..8].copy_from_slice(&secs.to_le_bytes());
    payload[8..12].copy_from_slice(&nsec.to_le_bytes());
    payload[12..14].copy_from_slice(&0_i16.to_le_bytes()); // UTC offset in minutes.
    payload[14..16].copy_from_slice(&0_i16.to_le_bytes()); // tzindex
    Ok(payload)
}

fn normalize_msgpack_ext_for_tarantool(value: &mut RmpvValue) -> Result<()> {
    match value {
        RmpvValue::Array(items) => {
            for item in items {
                normalize_msgpack_ext_for_tarantool(item)?;
            }
        }
        RmpvValue::Map(entries) => {
            for (k, v) in entries {
                normalize_msgpack_ext_for_tarantool(k)?;
                normalize_msgpack_ext_for_tarantool(v)?;
            }
        }
        RmpvValue::Ext(tag, data) if *tag == MSGPACK_EXT_TIMESTAMP => {
            let converted = timestamp_ext_to_tarantool_datetime_payload(data)?;
            *tag = TARANTOOL_EXT_DATETIME;
            *data = converted;
        }
        _ => {}
    }

    Ok(())
}

pub(crate) fn rmpv_to_tarantool_msgpack_bytes(mut value: RmpvValue) -> Result<Vec<u8>> {
    normalize_msgpack_ext_for_tarantool(&mut value)?;
    rmpv_to_msgpack_bytes(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tarantool_encoding_converts_timestamp_keys() {
        let entry = |key| RmpvValue::Map(vec![(key, RmpvValue::Ext(2, vec![0xff, 0]))]);
        let input = entry(RmpvValue::Ext(-1, 42_u32.to_be_bytes().to_vec()));
        let raw = rmpv_to_msgpack_bytes(&input).unwrap();
        assert_eq!(msgpack_bytes_to_rmpv(&raw).unwrap(), input);

        let normalized = rmpv_to_tarantool_msgpack_bytes(input).unwrap();
        assert_eq!(
            msgpack_bytes_to_rmpv(&normalized).unwrap(),
            entry(RmpvValue::Ext(4, 42_i64.to_le_bytes().to_vec()))
        );
    }

    #[test]
    fn timestamp32_uses_unsigned_seconds() {
        let payload = timestamp_ext_to_tarantool_datetime_payload(&u32::MAX.to_be_bytes()).unwrap();
        assert_eq!(payload, i64::from(u32::MAX).to_le_bytes());
    }

    #[test]
    fn timestamp64_preserves_all_34_seconds_bits() {
        let seconds = (1_u64 << 34) - 1;
        let packed = (999_999_999_u64 << 34) | seconds;
        let payload = timestamp_ext_to_tarantool_datetime_payload(&packed.to_be_bytes()).unwrap();
        assert_eq!(&payload[..8], &seconds.to_le_bytes());
        assert_eq!(&payload[8..12], &999_999_999_u32.to_le_bytes());
        assert_eq!(&payload[12..], &[0; 4]);
    }

    #[test]
    fn timestamp96_supports_negative_seconds_inside_containers() {
        let data = [1_u32.to_be_bytes().as_slice(), &(-2_i64).to_be_bytes()].concat();
        let nested = |value| RmpvValue::Map(vec![("time".into(), RmpvValue::Array(vec![value]))]);
        let bytes = rmpv_to_tarantool_msgpack_bytes(nested(RmpvValue::Ext(-1, data))).unwrap();
        let mut expected = (-2_i64).to_le_bytes().to_vec();
        expected.extend(1_u64.to_le_bytes());
        assert_eq!(
            msgpack_bytes_to_rmpv(&bytes).unwrap(),
            nested(RmpvValue::Ext(4, expected))
        );
    }

    #[test]
    fn malformed_timestamps_are_rejected() {
        for len in [0, 3, 5, 7, 9, 11, 13] {
            assert!(timestamp_ext_to_tarantool_datetime_payload(&vec![0; len]).is_err());
        }
        let packed = (1_000_000_000_u64 << 34).to_be_bytes();
        assert!(timestamp_ext_to_tarantool_datetime_payload(&packed).is_err());
        let mut long = [0; 12];
        long[..4].copy_from_slice(&1_000_000_000_u32.to_be_bytes());
        assert!(timestamp_ext_to_tarantool_datetime_payload(&long).is_err());
    }

    #[test]
    fn truncated_messagepack_is_rejected() {
        let bytes =
            rmpv_to_msgpack_bytes(&RmpvValue::Array(vec![42.into(), "abc".into()])).unwrap();
        for end in 0..bytes.len() {
            assert!(msgpack_bytes_to_rmpv(&bytes[..end]).is_err());
        }
    }
}
