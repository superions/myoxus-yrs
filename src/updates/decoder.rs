use crate::block::ClientID;
use crate::encoding::read::{Cursor, Error, MalformedKind, Read};
use std::convert::TryFrom;
use crate::*;
use std::sync::Arc;

/// Configurable resource and strictness limits for decoding untrusted Yjs wire payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeLimits {
    /// Maximum nesting depth of [`Any`] containers (`Array` / `Map`).
    pub max_depth: usize,
    /// Maximum number of distinct client entries in an update, state vector, or delete set.
    pub max_clients: usize,
    /// Maximum total number of blocks decoded in an update.
    pub max_blocks: usize,
    /// Maximum total number of ranges decoded in a delete set.
    pub max_delete_ranges: usize,
    /// Maximum byte length of any single decoded string.
    pub max_string_bytes: usize,
    /// Maximum byte length of any single decoded binary buffer.
    pub max_binary_bytes: usize,
    /// Maximum total number of entries decoded inside an [`Any`] value or `Any`/`JSON` block.
    pub max_any_entries: usize,
    /// Maximum total decoded elements across RLE/stream decoders.
    pub max_decoded_elements: usize,
    /// When `true`, reject payloads that contain unconsumed trailing bytes after decoding.
    pub reject_trailing_bytes: bool,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_depth: Any::DEFAULT_MAX_DEPTH,
            max_clients: 100_000,
            max_blocks: 1_000_000,
            max_delete_ranges: 1_000_000,
            max_string_bytes: 64 * 1024 * 1024,
            max_binary_bytes: 64 * 1024 * 1024,
            max_any_entries: 1_000_000,
            max_decoded_elements: 10_000_000,
            reject_trailing_bytes: false,
        }
    }
}

impl DecodeLimits {
    /// Preset with all numeric limits disabled (`usize::MAX`) and trailing bytes allowed.
    /// Use only for trusted local storage.
    pub const fn unlimited() -> Self {
        Self {
            max_depth: usize::MAX,
            max_clients: usize::MAX,
            max_blocks: usize::MAX,
            max_delete_ranges: usize::MAX,
            max_string_bytes: usize::MAX,
            max_binary_bytes: usize::MAX,
            max_any_entries: usize::MAX,
            max_decoded_elements: usize::MAX,
            reject_trailing_bytes: false,
        }
    }

    /// Returns a copy of these limits with `reject_trailing_bytes` set to `strict`.
    pub const fn with_reject_trailing_bytes(mut self, strict: bool) -> Self {
        self.reject_trailing_bytes = strict;
        self
    }
}

/// A trait that can be implemented by any other type in order to support lib0 decoding capability.
pub trait Decode: Sized {
    fn decode<D: Decoder>(decoder: &mut D) -> Result<Self, Error>;

    /// Helper function for decoding 1st version of lib0 encoding.
    fn decode_v1(data: &[u8]) -> Result<Self, Error> {
        let mut decoder = DecoderV1::from(data);
        Self::decode(&mut decoder)
    }

    /// Helper function for decoding 2nd version of lib0 encoding.
    fn decode_v2(data: &[u8]) -> Result<Self, Error> {
        let mut decoder = DecoderV2::new(Cursor::new(data))?;
        Self::decode(&mut decoder)
    }
}

/// Trait used by lib0 decoders. Natively lib0 encoding supports two versions:
///
/// 1. 1st version (implemented in Yrs) uses simple optimization techniques like var int encoding.
/// 2. 2nd version optimizes bigger batches of blocks by using run-length encoding.
///
/// Both of these define a common set of operations defined in this trait.  
pub trait Decoder: Read {
    /// Reset the value of current delete set state.
    fn reset_ds_cur_val(&mut self);

    /// Read next [crate::IdSet] clock value.
    fn read_ds_clock(&mut self) -> Result<u32, Error>;

    /// Read the number of clients stored in encoded [crate::IdSet].
    fn read_ds_len(&mut self) -> Result<u32, Error>;

    /// Read left origin of a currently decoded `Block`.
    fn read_left_id(&mut self) -> Result<ID, Error>;

    /// Read right origin of a currently decoded `Block`.
    fn read_right_id(&mut self) -> Result<ID, Error>;

    /// Read currently decoded client identifier.
    fn read_client(&mut self) -> Result<ClientID, Error>;

    /// Read info bit flags of a currently decoded `Block`.
    fn read_info(&mut self) -> Result<u8, Error>;

    /// Read bit flags determining type of parent of a currently decoded `Block`.
    fn read_parent_info(&mut self) -> Result<bool, Error>;

    /// Read type ref info of a currently decoded `Block` parent.
    fn read_type_ref(&mut self) -> Result<u8, Error>;

    /// Read length parameter.
    fn read_len(&mut self) -> Result<u32, Error>;

    /// Decode a JSON-like data type. It's a complex type which is an extension of native JavaScript
    /// Object Notation.
    fn read_any(&mut self) -> Result<Any, Error>;

    /// Decode an embedded JSON string into [Any] struct. It's a complex type which is an extension
    /// of native JavaScript Object Notation.
    fn read_json(&mut self) -> Result<Any, Error>;

    /// Read key string.
    fn read_key(&mut self) -> Result<Arc<str>, Error>;

    /// Consume a rest of the decoded buffer data and return it without parsing.
    fn read_to_end(&mut self) -> Result<&[u8], Error>;

    /// Decode an [`Any`] value enforcing the provided [`DecodeLimits`].
    fn read_any_with_limits(&mut self, limits: &DecodeLimits) -> Result<Any, Error>
    where
        Self: Sized,
    {
        Any::decode_with_limits(self, limits)
    }

    /// Decode a JSON/embedded [`Any`] value enforcing the provided [`DecodeLimits`].
    fn read_json_with_limits(&mut self, limits: &DecodeLimits) -> Result<Any, Error>
    where
        Self: Sized,
    {
        let src = self.read_string()?;
        if src.len() > limits.max_string_bytes {
            return Err(Error::Malformed(MalformedKind::LimitExceeded));
        }
        let val = Any::from_json(src)?;
        val.check_limits(limits)?;
        Ok(val)
    }
}

/// Version 1 of lib0 decoder.
pub struct DecoderV1<'a> {
    cursor: Cursor<'a>,
}

impl<'a> DecoderV1<'a> {
    pub fn new(cursor: Cursor<'a>) -> Self {
        DecoderV1 { cursor }
    }

    /// Returns `true` if unconsumed bytes remain in the underlying input buffer.
    #[inline]
    pub fn has_trailing_bytes(&self) -> bool {
        self.cursor.has_content()
    }

    fn read_id(&mut self) -> Result<ID, Error> {
        let client: u64 = self.read_var()?;
        let client = ClientID::try_new(client)
            .ok_or(Error::Malformed(MalformedKind::InvalidClientId))?;
        let clock = self.read_var()?;
        Ok(ID::new(client, clock))
    }
}

impl<'a> From<Cursor<'a>> for DecoderV1<'a> {
    fn from(cursor: Cursor<'a>) -> Self {
        Self::new(cursor)
    }
}

impl<'a> From<&'a [u8]> for DecoderV1<'a> {
    fn from(buf: &'a [u8]) -> Self {
        Self::new(Cursor::new(buf))
    }
}

impl<'a> Read for DecoderV1<'a> {
    #[inline]
    fn read_u8(&mut self) -> Result<u8, Error> {
        self.cursor.read_u8()
    }

    #[inline]
    fn read_exact(&mut self, len: usize) -> Result<&[u8], Error> {
        self.cursor.read_exact(len)
    }
}

impl<'a> Decoder for DecoderV1<'a> {
    #[inline]
    fn reset_ds_cur_val(&mut self) {
        /* no op */
    }

    #[inline]
    fn read_ds_clock(&mut self) -> Result<u32, Error> {
        self.read_var()
    }

    #[inline]
    fn read_ds_len(&mut self) -> Result<u32, Error> {
        self.read_var()
    }

    #[inline]
    fn read_left_id(&mut self) -> Result<ID, Error> {
        self.read_id()
    }

    #[inline]
    fn read_right_id(&mut self) -> Result<ID, Error> {
        self.read_id()
    }

    #[inline]
    fn read_client(&mut self) -> Result<ClientID, Error> {
        let client: u64 = self.cursor.read_var()?;
        ClientID::try_new(client).ok_or(Error::Malformed(MalformedKind::InvalidClientId))
    }

    #[inline]
    fn read_info(&mut self) -> Result<u8, Error> {
        self.cursor.read_u8()
    }

    #[inline]
    fn read_parent_info(&mut self) -> Result<bool, Error> {
        let info: u32 = self.cursor.read_var()?;
        Ok(info == 1)
    }

    #[inline]
    fn read_type_ref(&mut self) -> Result<u8, Error> {
        // In Yjs we use read_var_uint but use only 7 bit. So this is equivalent.
        self.cursor.read_u8()
    }

    #[inline]
    fn read_len(&mut self) -> Result<u32, Error> {
        self.read_var()
    }

    #[inline]
    fn read_any(&mut self) -> Result<Any, Error> {
        Any::decode(self)
    }

    fn read_json(&mut self) -> Result<Any, Error> {
        let src = self.read_string()?;
        Any::from_json(src)
    }

    #[inline]
    fn read_key(&mut self) -> Result<Arc<str>, Error> {
        let str: Arc<str> = self.read_string()?.into();
        Ok(str)
    }

    #[inline]
    fn read_to_end(&mut self) -> Result<&[u8], Error> {
        Ok(&self.cursor.buf[self.cursor.next..])
    }
}

/// Version 2 of lib0 decoder.
pub struct DecoderV2<'a> {
    cursor: Cursor<'a>,
    keys: Vec<Arc<str>>,
    ds_curr_val: u32,
    decoded_elements: usize,
    element_limit: usize,
    key_clock_decoder: IntDiffOptRleDecoder<'a>,
    client_decoder: UIntOptRleDecoder<'a>,
    left_clock_decoder: IntDiffOptRleDecoder<'a>,
    right_clock_decoder: IntDiffOptRleDecoder<'a>,
    info_decoder: RleDecoder<'a>,
    string_decoder: StringDecoder<'a>,
    parent_info_decoder: RleDecoder<'a>,
    type_ref_decoder: UIntOptRleDecoder<'a>,
    len_decoder: UIntOptRleDecoder<'a>,
}

impl<'a> DecoderV2<'a> {
    /// Default element budget formula: `1_000_000 + 16 * payload_len`.
    pub const fn default_element_limit(payload_len: usize) -> usize {
        1_000_000usize.saturating_add(16usize.saturating_mul(payload_len))
    }

    pub fn new(cursor: Cursor<'a>) -> Result<Self, Error> {
        let limit = Self::default_element_limit(cursor.buf.len());
        Self::with_element_limit(cursor, limit)
    }

    /// Creates a [`DecoderV2`] with an explicit decoded-element budget to bound RLE expansion.
    pub fn with_element_limit(mut cursor: Cursor<'a>, element_limit: usize) -> Result<Self, Error> {
        if cursor.has_content() {
            // read feature flag - currently unused
            let _: u8 = cursor.read_u8()?;
        }
        let mut idx = cursor.next;
        let buf = cursor.buf;

        let key_clock_buf = Self::read_buf(buf, &mut idx)?;
        let client_buf = Self::read_buf(buf, &mut idx)?;
        let left_clock_buf = Self::read_buf(buf, &mut idx)?;
        let right_clock_buf = Self::read_buf(buf, &mut idx)?;
        let info_buf = Self::read_buf(buf, &mut idx)?;
        let string_buf = Self::read_buf(buf, &mut idx)?;
        let parent_info_buf = Self::read_buf(buf, &mut idx)?;
        let type_ref_buf = Self::read_buf(buf, &mut idx)?;
        let len_buf = Self::read_buf(buf, &mut idx)?;
        let cursor = Cursor {
            buf: &buf[idx..],
            next: 0,
        };
        Ok(DecoderV2 {
            cursor,
            ds_curr_val: 0,
            decoded_elements: 0,
            element_limit,
            keys: Vec::new(),
            key_clock_decoder: IntDiffOptRleDecoder::new(Cursor::new(key_clock_buf)),
            client_decoder: UIntOptRleDecoder::new(Cursor::new(client_buf)),
            left_clock_decoder: IntDiffOptRleDecoder::new(Cursor::new(left_clock_buf)),
            right_clock_decoder: IntDiffOptRleDecoder::new(Cursor::new(right_clock_buf)),
            info_decoder: RleDecoder::new(Cursor::new(info_buf)),
            string_decoder: StringDecoder::new(Cursor::new(string_buf))?,
            parent_info_decoder: RleDecoder::new(Cursor::new(parent_info_buf)),
            type_ref_decoder: UIntOptRleDecoder::new(Cursor::new(type_ref_buf)),
            len_decoder: UIntOptRleDecoder::new(Cursor::new(len_buf)),
        })
    }

    /// Returns `true` if unconsumed bytes remain in the underlying tail buffer.
    #[inline]
    pub fn has_trailing_bytes(&self) -> bool {
        self.cursor.has_content()
    }

    #[inline]
    fn charge_element(&mut self) -> Result<(), Error> {
        if self.decoded_elements >= self.element_limit {
            return Err(Error::Malformed(MalformedKind::LimitExceeded));
        }
        self.decoded_elements += 1;
        Ok(())
    }

    fn read_usize(buf: &[u8], idx: &mut usize) -> Result<usize, Error> {
        let mut num: usize = 0;
        let mut len: usize = 0;
        loop {
            // buffer can end in the middle of a varint, so every byte must be bounds-checked
            let r = *buf.get(*idx).ok_or(Error::InvalidVarInt)?;
            *idx += 1;
            if len >= usize::BITS as usize {
                // number cannot be represented as usize
                return Err(Error::InvalidVarInt);
            }
            num |= (r as usize & 127) << len;
            len += 7;
            if r < 128 {
                return Ok(num);
            }
        }
    }

    fn read_buf(buf: &'a [u8], idx: &mut usize) -> Result<&'a [u8], Error> {
        let len = Self::read_usize(buf, idx)?;
        let start = *idx;
        match start.checked_add(len) {
            Some(end) if end <= buf.len() => {
                *idx = end;
                Ok(&buf[start..end])
            }
            _ => Err(Error::EndOfBuffer(len)),
        }
    }
}

impl<'a> Read for DecoderV2<'a> {
    #[inline]
    fn read_exact(&mut self, len: usize) -> Result<&[u8], Error> {
        self.cursor.read_exact(len)
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8, Error> {
        self.cursor.read_u8()
    }

    #[inline]
    fn read_string(&mut self) -> Result<&str, Error> {
        self.charge_element()?;
        self.string_decoder.read_str()
    }
}

impl<'a> Decoder for DecoderV2<'a> {
    fn reset_ds_cur_val(&mut self) {
        self.ds_curr_val = 0;
    }

    fn read_ds_clock(&mut self) -> Result<u32, Error> {
        self.charge_element()?;
        let delta = self.cursor.read_var::<u32>()?;
        self.ds_curr_val = self
            .ds_curr_val
            .checked_add(delta)
            .ok_or(Error::Malformed(MalformedKind::ClockOverflow))?;
        Ok(self.ds_curr_val)
    }

    fn read_ds_len(&mut self) -> Result<u32, Error> {
        self.charge_element()?;
        let diff = self
            .cursor
            .read_var::<u32>()?
            .checked_add(1)
            .ok_or(Error::Malformed(MalformedKind::ClockOverflow))?;
        self.ds_curr_val = self
            .ds_curr_val
            .checked_add(diff)
            .ok_or(Error::Malformed(MalformedKind::ClockOverflow))?;
        Ok(diff)
    }

    fn read_left_id(&mut self) -> Result<ID, Error> {
        self.charge_element()?;
        let client = ClientID::try_new(self.client_decoder.read_u64()?)
            .ok_or(Error::Malformed(MalformedKind::InvalidClientId))?;
        let clock = self.left_clock_decoder.read_u32()?;
        Ok(ID::new(client, clock))
    }

    fn read_right_id(&mut self) -> Result<ID, Error> {
        self.charge_element()?;
        let client = ClientID::try_new(self.client_decoder.read_u64()?)
            .ok_or(Error::Malformed(MalformedKind::InvalidClientId))?;
        let clock = self.right_clock_decoder.read_u32()?;
        Ok(ID::new(client, clock))
    }

    fn read_client(&mut self) -> Result<ClientID, Error> {
        self.charge_element()?;
        ClientID::try_new(self.client_decoder.read_u64()?)
            .ok_or(Error::Malformed(MalformedKind::InvalidClientId))
    }

    fn read_info(&mut self) -> Result<u8, Error> {
        self.charge_element()?;
        self.info_decoder.read_u8()
    }

    fn read_parent_info(&mut self) -> Result<bool, Error> {
        self.charge_element()?;
        Ok(self.parent_info_decoder.read_u8()? == 1)
    }

    fn read_type_ref(&mut self) -> Result<u8, Error> {
        self.charge_element()?;
        u8::try_from(self.type_ref_decoder.read_u64()?).map_err(|_| Error::UnexpectedValue)
    }

    fn read_len(&mut self) -> Result<u32, Error> {
        self.charge_element()?;
        u32::try_from(self.len_decoder.read_u64()?).map_err(|_| Error::InvalidVarInt)
    }

    fn read_any(&mut self) -> Result<Any, Error> {
        self.charge_element()?;
        Any::decode(&mut self.cursor)
    }

    fn read_json(&mut self) -> Result<Any, Error> {
        self.charge_element()?;
        Any::decode(&mut self.cursor)
    }

    fn read_key(&mut self) -> Result<Arc<str>, Error> {
        self.charge_element()?;
        let key_clock = self.key_clock_decoder.read_u32()?;
        if let Some(key) = self.keys.get(key_clock as usize) {
            Ok(key.clone())
        } else {
            let key: Arc<str> = self.string_decoder.read_str()?.into();
            self.keys.push(key.clone());
            Ok(key)
        }
    }

    #[inline]
    fn read_to_end(&mut self) -> Result<&[u8], Error> {
        Ok(&self.cursor.buf[self.cursor.next..])
    }

    fn read_any_with_limits(&mut self, limits: &DecodeLimits) -> Result<Any, Error> {
        self.charge_element()?;
        Any::decode_with_limits(&mut self.cursor, limits)
    }

    fn read_json_with_limits(&mut self, limits: &DecodeLimits) -> Result<Any, Error> {
        self.charge_element()?;
        Any::decode_with_limits(&mut self.cursor, limits)
    }
}

struct IntDiffOptRleDecoder<'a> {
    cursor: Cursor<'a>,
    last: u32,
    count: u64,
    diff: i64,
}

impl<'a> IntDiffOptRleDecoder<'a> {
    fn new(cursor: Cursor<'a>) -> Self {
        IntDiffOptRleDecoder {
            cursor,
            last: 0,
            count: 0,
            diff: 0,
        }
    }

    fn read_u32(&mut self) -> Result<u32, Error> {
        if self.count == 0 {
            let diff = self.cursor.read_var::<i64>()?;
            // if the first bit is set, we read more data
            let has_count = diff & 1;
            self.diff = diff >> 1;
            self.count = if has_count != 0 {
                (self.cursor.read_var::<u32>()? as u64) + 2
            } else {
                1
            };
        }
        let next = (self.last as i64)
            .checked_add(self.diff)
            .ok_or(Error::InvalidVarInt)?;
        self.last = u32::try_from(next).map_err(|_| Error::InvalidVarInt)?;
        self.count -= 1;
        Ok(self.last)
    }
}

struct UIntOptRleDecoder<'a> {
    cursor: Cursor<'a>,
    last: u64,
    count: u64,
}

impl<'a> UIntOptRleDecoder<'a> {
    fn new(cursor: Cursor<'a>) -> Self {
        UIntOptRleDecoder {
            cursor,
            last: 0,
            count: 0,
        }
    }

    fn read_u64(&mut self) -> Result<u64, Error> {
        if self.count == 0 {
            let s = self.cursor.read_var_signed::<i64>()?;
            // if the sign is negative, we read the count too, otherwise count is 1
            let is_negative = s.is_negative();
            if is_negative {
                self.count = (self.cursor.read_var::<u32>()? as u64) + 2;
                self.last = s.value().unsigned_abs();
            } else {
                self.count = 1;
                self.last = u64::try_from(s.value()).map_err(|_| Error::InvalidVarInt)?;
            }
        }
        self.count -= 1;
        Ok(self.last)
    }
}

enum RleCount {
    Finite(u64),
    Tail,
}

struct RleDecoder<'a> {
    cursor: Cursor<'a>,
    last: u8,
    count: RleCount,
}

impl<'a> RleDecoder<'a> {
    fn new(cursor: Cursor<'a>) -> Self {
        RleDecoder {
            cursor,
            last: 0,
            count: RleCount::Finite(0),
        }
    }

    fn read_u8(&mut self) -> Result<u8, Error> {
        match self.count {
            RleCount::Finite(0) => {
                self.last = self.cursor.read_u8()?;
                if self.cursor.has_content() {
                    let run = (self.cursor.read_var::<u32>()? as u64) + 1;
                    self.count = RleCount::Finite(run - 1);
                } else {
                    self.count = RleCount::Tail;
                }
                Ok(self.last)
            }
            RleCount::Finite(n) => {
                self.count = RleCount::Finite(n - 1);
                Ok(self.last)
            }
            RleCount::Tail => Ok(self.last),
        }
    }
}

struct StringDecoder<'a> {
    buf: &'a str,
    len_decoder: UIntOptRleDecoder<'a>,
    pos: usize,
}

impl<'a> StringDecoder<'a> {
    fn new(cursor: Cursor<'a>) -> Result<Self, Error> {
        let buf = cursor.buf;
        let mut next = cursor.next;
        let str_bin = DecoderV2::read_buf(buf, &mut next)?;
        // Wire bytes must be valid UTF-8.
        let str = std::str::from_utf8(str_bin).map_err(|_| Error::Malformed(MalformedKind::Utf8))?;
        let len_decoder = UIntOptRleDecoder::new(Cursor { buf, next });
        Ok(StringDecoder {
            pos: 0,
            buf: str,
            len_decoder,
        })
    }

    fn read_str(&mut self) -> Result<&'a str, Error> {
        let mut remaining =
            usize::try_from(self.len_decoder.read_u64()?).map_err(|_| Error::InvalidVarInt)?;
        let mut i = 0;
        let start = &self.buf[self.pos..];
        for c in start.chars() {
            if remaining == 0 {
                break;
            }
            let utf16_len = c.len_utf16();
            remaining = remaining
                .checked_sub(utf16_len)
                .ok_or(Error::Malformed(MalformedKind::Utf8))?;
            i += c.len_utf8(); // rust uses offsets as utf-8 bytes
        }
        if remaining != 0 {
            return Err(Error::EndOfBuffer(remaining));
        }
        let result = &start[..i];
        self.pos += i;
        Ok(result)
    }
}

#[cfg(test)]
mod test {
    use crate::updates::decoder::{Decode, DecoderV2};
    use crate::Update;

    #[test]
    fn decode_v2_unterminated_varint_returns_error() {
        // first byte is the feature flag, second one is a varint continuation byte with no
        // following data
        assert!(Update::decode_v2(&[0x80, 0xFF]).is_err());
        assert!(Update::decode_v2(&[0x00, 0xFF]).is_err());
        assert!(Update::decode_v2(&[0x00, 0x80]).is_err());
        assert!(Update::decode_v2(&[0x00, 0xFF, 0xFF, 0xFF]).is_err());
    }

    #[test]
    fn decode_v2_long_varint_returns_error() {
        // continuation bytes which never terminate, or terminate after exceeding usize bounds
        for len in 1..40 {
            let mut buf = vec![0x00];
            buf.extend(std::iter::repeat_n(0xFF, len));
            assert!(
                Update::decode_v2(&buf).is_err(),
                "unterminated, {len} bytes"
            );

            buf.push(0x01);
            assert!(Update::decode_v2(&buf).is_err(), "terminated, {len} bytes");
        }
    }

    #[test]
    fn decoder_v2_read_usize_bounds() {
        let read = |buf: &[u8]| {
            let mut idx = 0;
            DecoderV2::read_usize(buf, &mut idx)
        };
        assert!(read(&[]).is_err());
        assert!(read(&[0xFF]).is_err());
        assert!(read(&[0xFF, 0xFF]).is_err());
        assert_eq!(read(&[0x00]).unwrap(), 0);
        assert_eq!(read(&[0x7F]).unwrap(), 127);
        assert_eq!(read(&[0x80, 0x01]).unwrap(), 128);

        // largest value representable in 64 bits takes 10 bytes
        let max = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
        if usize::BITS == 64 {
            assert_eq!(read(&max).unwrap(), usize::MAX);
        }
        // an 11-byte varint can never fit into a usize
        let too_long = [
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01,
        ];
        assert!(read(&too_long).is_err());
    }

    #[test]
    fn decoder_v2_read_buf_length_overflow() {
        // declared length is close to usize::MAX, so `start + len` must not overflow
        let mut buf = vec![0xFF; 9];
        buf.push(0x01);
        buf.push(0x00);
        let mut idx = 0;
        assert!(DecoderV2::read_buf(&buf, &mut idx).is_err());
    }

    #[test]
    fn decode_v2_malformed_input_never_panics() {
        // exhaustive over all 1 and 2-byte inputs, for both encoding versions
        for a in 0..=u8::MAX {
            let _ = Update::decode_v1(&[a]);
            let _ = Update::decode_v2(&[a]);
            for b in 0..=u8::MAX {
                let _ = Update::decode_v1(&[a, b]);
                let _ = Update::decode_v2(&[a, b]);
            }
        }

        // deterministic pseudo-random short inputs (xorshift, fixed seed)
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..5_000 {
            let len = (next() % 24) as usize;
            let buf: Vec<u8> = (0..len)
                .map(|_| match next() % 4 {
                    // bias towards varint continuation bytes, the interesting case
                    0 => 0xFF,
                    1 => 0x80 | (next() as u8 & 0x7F),
                    _ => next() as u8,
                })
                .collect();
            let _ = Update::decode_v2(&buf);
        }
    }
}
