use crate::bindings::helpers::{batch_limit, illegal_params};
use crate::bindings::tarantool::tarantool::types::BoxError;
use rmpv::decode::read_value_ref;
use std::io::Cursor;

const FAST_SCAN_MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ValueKind {
    Array,
    Map,
    Other,
}

struct Scanner<'a> {
    data: &'a [u8],
    position: usize,
    non_finite: bool,
    reserved: bool,
    // Marker and offset of the extension type byte, excluding the length header.
    extension: Option<(u8, usize)>,
}

impl<'a> Scanner<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            position: 0,
            non_finite: false,
            reserved: false,
            extension: None,
        }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.position)?;
        self.position += 1;
        Some(value)
    }

    fn read_u16(&mut self) -> Option<u16> {
        let bytes: [u8; 2] = self.take(2)?.try_into().ok()?;
        Some(u16::from_be_bytes(bytes))
    }

    fn read_u32(&mut self) -> Option<u32> {
        let bytes: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    }

    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.position.checked_add(len)?;
        let bytes = self.data.get(self.position..end)?;
        self.position = end;
        Some(bytes)
    }

    fn skip(&mut self, len: u64) -> Option<()> {
        self.take(usize::try_from(len).ok()?).map(|_| ())
    }

    fn read_marker(&mut self) -> Option<(ValueKind, u64)> {
        let marker = self.read_u8()?;
        let result = match marker {
            0x00..=0x7f | 0xc0 | 0xc2..=0xc3 | 0xe0..=0xff => (ValueKind::Other, 0),
            0x80..=0x8f => (ValueKind::Map, u64::from(marker & 0x0f) * 2),
            0x90..=0x9f => (ValueKind::Array, u64::from(marker & 0x0f)),
            0xa0..=0xbf => {
                self.skip(u64::from(marker & 0x1f))?;
                (ValueKind::Other, 0)
            }
            0xc4 | 0xd9 => {
                let len = u64::from(self.read_u8()?);
                self.skip(len)?;
                (ValueKind::Other, 0)
            }
            0xc5 | 0xda => {
                let len = u64::from(self.read_u16()?);
                self.skip(len)?;
                (ValueKind::Other, 0)
            }
            0xc6 | 0xdb => {
                let len = u64::from(self.read_u32()?);
                self.skip(len)?;
                (ValueKind::Other, 0)
            }
            0xc7..=0xc9 | 0xd4..=0xd8 => {
                let len = match marker {
                    0xc7 => u64::from(self.read_u8()?),
                    0xc8 => u64::from(self.read_u16()?),
                    0xc9 => u64::from(self.read_u32()?),
                    _ => 1 << (marker - 0xd4),
                };
                self.extension = Some((marker, self.position));
                self.skip(len + 1)?;
                (ValueKind::Other, 0)
            }
            0xca => {
                let value = f32::from_bits(self.read_u32()?);
                self.non_finite |= !value.is_finite();
                (ValueKind::Other, 0)
            }
            0xcb => {
                let bytes = self.take(8)?.try_into().ok()?;
                self.non_finite |= !f64::from_be_bytes(bytes).is_finite();
                (ValueKind::Other, 0)
            }
            0xce | 0xd2 => {
                self.skip(4)?;
                (ValueKind::Other, 0)
            }
            0xcf | 0xd3 => {
                self.skip(8)?;
                (ValueKind::Other, 0)
            }
            0xcc | 0xd0 => {
                self.skip(1)?;
                (ValueKind::Other, 0)
            }
            0xcd | 0xd1 => {
                self.skip(2)?;
                (ValueKind::Other, 0)
            }
            0xdc => (ValueKind::Array, u64::from(self.read_u16()?)),
            0xdd => (ValueKind::Array, u64::from(self.read_u32()?)),
            0xde => (ValueKind::Map, u64::from(self.read_u16()?) * 2),
            0xdf => (ValueKind::Map, u64::from(self.read_u32()?) * 2),
            0xc1 => {
                self.reserved = true;
                return None;
            }
        };
        Some(result)
    }
}

fn scan_value(scanner: &mut Scanner<'_>) -> Option<ValueKind> {
    let (root_kind, root_children) = scanner.read_marker()?;
    if root_children == 0 {
        return Some(root_kind);
    }

    let mut remaining = [0_u64; FAST_SCAN_MAX_DEPTH];
    remaining[0] = root_children;
    let mut depth = 1;

    loop {
        let (_, children) = scanner.read_marker()?;
        if children != 0 {
            if depth == FAST_SCAN_MAX_DEPTH {
                return None;
            }
            remaining[depth] = children;
            depth += 1;
            continue;
        }

        loop {
            remaining[depth - 1] -= 1;
            if remaining[depth - 1] != 0 {
                break;
            }
            depth -= 1;
            if depth == 0 {
                return Some(root_kind);
            }
        }
    }
}

/// Retain rmpv's depth limit and diagnostics on the slow path.
fn read_prefix(data: &[u8]) -> Result<(rmpv::ValueRef<'_>, usize), String> {
    let mut cursor = Cursor::new(data);
    let value = read_value_ref(&mut cursor).map_err(|_| {
        let mut owning_cursor = Cursor::new(data);
        match rmpv::decode::read_value(&mut owning_cursor) {
            Err(error) => format!("Invalid MsgPack data: {error}"),
            Ok(_) => "Invalid MsgPack data: borrowed decoder rejected valid data".to_string(),
        }
    })?;
    Ok((value, cursor.position() as usize))
}

fn scan_prefix(data: &[u8]) -> Result<(ValueKind, Scanner<'_>), String> {
    let mut scanner = Scanner::new(data);
    if let Some(kind) = scan_value(&mut scanner) {
        return Ok((kind, scanner));
    }
    if scanner.reserved {
        return Err("Invalid MsgPack data: reserved marker 0xc1".into());
    }
    // rmpv treats reserved marker 0xc1 as nil. Once the decoder has
    // established the boundary, check the markers without a depth stack.
    let (value, len) = read_prefix(data)?;
    scanner.position = 0;
    while scanner.position < len {
        scanner
            .read_marker()
            .ok_or("Invalid MsgPack data: reserved marker 0xc1")?;
    }
    let kind = match value {
        rmpv::ValueRef::Array(_) => ValueKind::Array,
        rmpv::ValueRef::Map(_) => ValueKind::Map,
        _ => ValueKind::Other,
    };
    Ok((kind, scanner))
}

/// Returns the length of the first value, allowing more tuple fields to follow.
pub(crate) fn msgpack_value_len(data: &[u8]) -> Result<usize, String> {
    scan_prefix(data).map(|(_, scanner)| scanner.position)
}

fn scan_complete_value<'a>(
    data: &'a [u8],
    empty_message: &str,
) -> Result<(ValueKind, Scanner<'a>), String> {
    if data.is_empty() {
        return Err(empty_message.to_string());
    }
    let (kind, scanner) = scan_prefix(data)?;
    if scanner.position != data.len() {
        return Err("Trailing bytes after MsgPack value".to_string());
    }
    Ok((kind, scanner))
}

pub fn validate_msgpack_value(data: &[u8]) -> Result<(), String> {
    scan_complete_value(data, "MessagePack data is empty").map(|_| ())
}

pub(crate) fn validate_json_input(data: &[u8]) -> Result<(), String> {
    let (_, scanner) = scan_complete_value(data, "MessagePack data is empty")?;
    // serde_json::Value silently converts NaN and infinities to null.
    if scanner.non_finite {
        return Err("JSON cannot represent non-finite numbers".to_string());
    }
    Ok(())
}

/// Returns whether any extension payloads need validation on TX.
pub fn validate_msgpack_array(data: &[u8]) -> Result<bool, String> {
    let (kind, scanner) = scan_complete_value(data, "Tuple data is empty")?;
    if kind == ValueKind::Array {
        return Ok(scanner.extension.is_some());
    }
    let (other, _) = read_prefix(data)?;
    Err(format!(
        "Expected MsgPack array, got {:?}",
        other.to_owned()
    ))
}

/// Keep offsets into the original buffer so the TX job can borrow each key.
pub(crate) struct BatchKey {
    pub range: std::ops::Range<usize>,
    pub has_extensions: bool,
}

pub(crate) fn validate_batch(data: &[u8]) -> Result<Vec<BatchKey>, BoxError> {
    if data.len() > 64 * 1024 {
        return Err(batch_limit("Encoded keys exceed 64 KiB"));
    }
    let mut header = Scanner::new(data);
    let Some((ValueKind::Array, count)) = header.read_marker() else {
        return Err(illegal_params("Expected a MessagePack array of keys"));
    };
    if count > 32 {
        return Err(batch_limit("Batch exceeds 32 keys"));
    }
    let mut keys = Vec::with_capacity(count as usize);
    let mut offset = header.position;
    for _ in 0..count {
        let (kind, key) = scan_prefix(&data[offset..]).map_err(illegal_params)?;
        if kind != ValueKind::Array {
            return Err(illegal_params("Expected a MessagePack array for each key"));
        }
        keys.push(BatchKey {
            range: offset..offset + key.position,
            has_extensions: key.extension.is_some(),
        });
        offset += key.position;
    }
    if offset != data.len() {
        return Err(illegal_params("Trailing bytes after MessagePack keys"));
    }
    Ok(keys)
}

/// Walk a structurally validated array, including extensions in nested values.
pub(crate) fn check_extensions(
    data: &[u8],
    mut check: impl FnMut(u8, u8, &[u8]) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut scanner = Scanner::new(data);
    while scanner.position < data.len() {
        scanner.read_marker().ok_or("Invalid MsgPack data")?;
        if let Some((marker, pos)) = scanner.extension.take() {
            check(marker, data[pos], &data[pos + 1..scanner.position])?;
        }
    }
    Ok(())
}

pub fn validate_msgpack_map(data: &[u8]) -> Result<(), String> {
    if scan_complete_value(data, "Map data is empty")?.0 == ValueKind::Map {
        return Ok(());
    }
    let (other, _) = read_prefix(data)?;
    Err(format!("Expected MsgPack map, got {:?}", other.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_value_for_marker(marker: u8) -> Option<Vec<u8>> {
        let mut data = vec![marker];
        match marker {
            0x00..=0x7f | 0xc0 | 0xc2..=0xc3 | 0xe0..=0xff => {}
            0x80..=0x8f => data.resize(1 + usize::from(marker & 0x0f) * 2, 0xc0),
            0x90..=0x9f => data.resize(1 + usize::from(marker & 0x0f), 0xc0),
            0xa0..=0xbf => data.resize(1 + usize::from(marker & 0x1f), 0),
            0xc4 | 0xd9 => data.push(0),
            0xc5 | 0xda | 0xdc | 0xde => data.extend_from_slice(&[0, 0]),
            0xc6 | 0xdb | 0xdd | 0xdf => data.extend_from_slice(&[0, 0, 0, 0]),
            0xc7 => data.extend_from_slice(&[0, 0]),
            0xc8 => data.extend_from_slice(&[0, 0, 0]),
            0xc9 => data.extend_from_slice(&[0, 0, 0, 0, 0]),
            0xca | 0xce | 0xd2 => data.resize(5, 0),
            0xcb | 0xcf | 0xd3 => data.resize(9, 0),
            0xcc | 0xd0 => data.push(0),
            0xcd | 0xd1 => data.extend_from_slice(&[0, 0]),
            0xd4 => data.resize(3, 0),
            0xd5 => data.resize(4, 0),
            0xd6 => data.resize(6, 0),
            0xd7 => data.resize(10, 0),
            0xd8 => data.resize(18, 0),
            0xc1 => return None,
        }
        Some(data)
    }

    fn owning_read_complete_value(data: &[u8], empty_message: &str) -> Result<rmpv::Value, String> {
        if data.is_empty() {
            return Err(empty_message.to_string());
        }
        let mut cursor = Cursor::new(data);
        let value = rmpv::decode::read_value(&mut cursor)
            .map_err(|e| format!("Invalid MsgPack data: {e}"))?;
        if cursor.position() != data.len() as u64 {
            return Err("Trailing bytes after MsgPack value".to_string());
        }
        Ok(value)
    }

    fn owning_validate_value(data: &[u8]) -> Result<(), String> {
        owning_read_complete_value(data, "MessagePack data is empty").map(|_| ())
    }

    fn owning_validate_array(data: &[u8]) -> Result<(), String> {
        match owning_read_complete_value(data, "Tuple data is empty")? {
            value if value.is_array() => Ok(()),
            other => Err(format!("Expected MsgPack array, got {other:?}")),
        }
    }

    fn owning_validate_map(data: &[u8]) -> Result<(), String> {
        match owning_read_complete_value(data, "Map data is empty")? {
            value if value.is_map() => Ok(()),
            other => Err(format!("Expected MsgPack map, got {other:?}")),
        }
    }

    #[test]
    fn validates_exactly_one_complete_value() {
        assert!(validate_msgpack_value(&[0x01]).is_ok());
        assert!(validate_msgpack_value(&[]).is_err());
        assert!(validate_msgpack_value(&[0xd9, 0x02, b'a']).is_err());
        assert!(validate_msgpack_value(&[0x01, 0x02]).is_err());
    }

    #[test]
    fn rejects_reserved_markers_but_allows_payload_bytes() {
        // Both rmpv decoders accept 0xc1 as nil, including in nested values.
        assert!(validate_msgpack_value(&[0xc1]).is_err());
        assert!(validate_msgpack_array(&[0x91, 0xc1]).is_err());
        assert!(validate_msgpack_map(&[0x81, 0x01, 0xc1]).is_err());
        assert!(validate_msgpack_value(&[0xc4, 0x01, 0xc1]).is_ok());
        assert!(validate_msgpack_value(&[0xd4, 0x01, 0xc1]).is_ok());
    }

    #[test]
    fn scans_only_the_first_value_even_beyond_the_fast_depth_limit() {
        for depth in [1, FAST_SCAN_MAX_DEPTH + 1] {
            let mut data = vec![0x91; depth];
            data.extend_from_slice(&[0xc0, 0xc1]);
            assert_eq!(msgpack_value_len(&data).unwrap(), depth + 1);
            assert!(validate_msgpack_array(&data).is_err());

            data.truncate(depth);
            assert!(msgpack_value_len(&data).is_err());
            data.push(0xc1);
            assert!(msgpack_value_len(&data).is_err());
            assert!(validate_msgpack_array(&data).is_err());
        }
    }

    #[test]
    fn checks_each_extension_beyond_the_fast_depth_limit() {
        let mut data = vec![0x91; FAST_SCAN_MAX_DEPTH + 1];
        data.extend_from_slice(&[0x92, 0xd4, 2, 0, 0xd8, 2]);
        data.extend_from_slice(&[0; 16]);
        assert_eq!(validate_msgpack_array(&data), Ok(true));
        let mut lengths = Vec::new();
        check_extensions(&data, |_, tag, bytes| {
            assert_eq!(tag, 2);
            lengths.push(bytes.len());
            Ok(())
        })
        .unwrap();
        assert_eq!(lengths, [1, 16]);
    }

    #[test]
    fn non_finite_numbers_are_only_rejected_for_json() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1.25] {
            let mut data = vec![0x91; FAST_SCAN_MAX_DEPTH + 1];
            data.push(0xcb);
            data.extend_from_slice(&value.to_be_bytes());
            assert!(validate_msgpack_array(&data).is_ok());
            assert_eq!(validate_json_input(&data).is_ok(), value.is_finite());
        }
    }

    #[test]
    fn validates_exactly_one_complete_array() {
        assert!(validate_msgpack_array(&[0x92, 0x01, 0x02]).is_ok());
        assert!(validate_msgpack_array(&[]).is_err());
        assert!(validate_msgpack_array(&[0x92, 0x01]).is_err());
        assert!(validate_msgpack_array(&[0x81, 0xa1, b'a', 0x01]).is_err());
        assert!(validate_msgpack_array(&[0x90, 0x00]).is_err());
    }

    #[test]
    fn validates_exactly_one_complete_map() {
        assert!(validate_msgpack_map(&[0x81, 0xa1, b'a', 0x01]).is_ok());
        assert!(validate_msgpack_map(&[]).is_err());
        assert!(validate_msgpack_map(&[0x81, 0xa1, b'a']).is_err());
        assert!(validate_msgpack_map(&[0x90]).is_err());
        assert!(validate_msgpack_map(&[0x80, 0x00]).is_err());
    }

    #[test]
    fn fast_scanner_handles_every_valid_marker() {
        for marker in u8::MIN..=u8::MAX {
            let Some(data) = minimal_value_for_marker(marker) else {
                continue;
            };
            let mut scanner = Scanner::new(&data);
            scan_value(&mut scanner)
                .unwrap_or_else(|| panic!("fast scanner rejected marker 0x{marker:02x}"));
            assert_eq!(scanner.position, data.len(), "marker 0x{marker:02x}");

            let mut remaining = data.as_slice();
            rmpv::decode::read_value_ref(&mut remaining).unwrap();
            assert!(remaining.is_empty(), "marker 0x{marker:02x}");
        }
    }

    #[test]
    fn borrowed_validation_matches_owning_decoder() {
        let mut cases = vec![
            vec![],
            vec![0xc0],
            vec![0x01],
            vec![0xa1, b'a'],
            vec![0xa1, 0xff],
            vec![0xc4, 0x02, 0x00, 0xff],
            vec![0xd4, 0x01, 0xaa],
            vec![0xc7, 0x02, 0xff, 0x01, 0x02],
            vec![0x92, 0x01, 0x02],
            vec![0x81, 0xa1, b'a', 0x01],
            vec![0x92, 0x01],
            vec![0x81, 0xa1, b'a'],
            vec![0xd9, 0x02, b'a'],
            vec![0x01, 0x02],
        ];

        let mut large_binary_array = Vec::with_capacity(1024 * 1024 + 6);
        large_binary_array.extend_from_slice(&[0x91, 0xc6]);
        large_binary_array.extend_from_slice(&(1024_u32 * 1024).to_be_bytes());
        large_binary_array.resize(1024 * 1024 + 6, 0x5a);
        cases.push(large_binary_array);

        let mut wide_array = Vec::with_capacity(100_005);
        wide_array.extend_from_slice(&[0xdd, 0x00, 0x01, 0x86, 0xa0]);
        wide_array.resize(100_005, 0x01);
        cases.push(wide_array);

        for data in cases {
            assert_eq!(validate_msgpack_value(&data), owning_validate_value(&data));
            assert_eq!(
                validate_msgpack_array(&data).map(|_| ()),
                owning_validate_array(&data)
            );
            assert_eq!(validate_msgpack_map(&data), owning_validate_map(&data));
        }

        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(|| {
                for depth in [1, 1023, 1024, 1025] {
                    let mut nested = vec![0x91; depth];
                    nested.push(0xc0);
                    assert_eq!(
                        validate_msgpack_value(&nested),
                        owning_validate_value(&nested)
                    );
                    assert_eq!(
                        validate_msgpack_array(&nested).map(|_| ()),
                        owning_validate_array(&nested)
                    );
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
