use crate::any::Any;
use crate::block::{
    split_str, Block, BlockRange, ClientID, Item, ItemContent, SplittableString,
    BLOCK_GC_REF_NUMBER, BLOCK_ITEM_ANY_REF_NUMBER, BLOCK_ITEM_BINARY_REF_NUMBER,
    BLOCK_ITEM_DELETED_REF_NUMBER, BLOCK_ITEM_DOC_REF_NUMBER, BLOCK_ITEM_EMBED_REF_NUMBER,
    BLOCK_ITEM_FORMAT_REF_NUMBER, BLOCK_ITEM_JSON_REF_NUMBER, BLOCK_ITEM_STRING_REF_NUMBER,
    BLOCK_ITEM_TYPE_REF_NUMBER, BLOCK_SKIP_REF_NUMBER, HAS_ORIGIN, HAS_PARENT_SUB,
    HAS_RIGHT_ORIGIN,
};
use crate::branch::{Branch, BranchPtr};
use crate::doc::{Doc, OffsetKind, Options};
use crate::encoding::read::{Cursor, Error, MalformedKind};
use crate::error::UpdateError;
use crate::id_set::IdSet;
use crate::store::Store;
use crate::transaction::TransactionMut;
use crate::types::{TypePtr, TypeRef};
use crate::updates::decoder::{Decode, DecodeLimits, Decoder, DecoderV1, DecoderV2};
use crate::updates::encoder::{Encode, Encoder};
use crate::utils::client_hasher::ClientHasher;
use crate::{StateVector, ID};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::BuildHasherDefault;
use std::sync::Arc;

/// Wire-level parent reference for unintegrated update items.
/// Contains only pure value types so [`Update`] is unconditionally `Send + Sync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WireParent {
    Unknown,
    Named(Arc<str>),
    ID(ID),
}

impl WireParent {
    fn into_type_ptr(self) -> TypePtr {
        match self {
            WireParent::Unknown => TypePtr::Unknown,
            WireParent::Named(name) => TypePtr::Named(name),
            WireParent::ID(id) => TypePtr::ID(id),
        }
    }
}

/// Wire-level item content for unintegrated update items.
/// Decouples decoded updates from live [`Branch`] observers and [`Doc`] handles so [`Update`]
/// is unconditionally `Send + Sync` under all feature configurations.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WireContent {
    Any(Vec<Any>),
    Binary(Vec<u8>),
    Deleted(u32),
    Doc(Options),
    Json(Vec<String>),
    Embed(Box<Any>),
    Format(Arc<str>, Box<Any>),
    String(SplittableString),
    Type(TypeRef),
}

impl WireContent {
    pub(crate) fn get_ref_number(&self) -> u8 {
        match self {
            WireContent::Any(_) => BLOCK_ITEM_ANY_REF_NUMBER,
            WireContent::Binary(_) => BLOCK_ITEM_BINARY_REF_NUMBER,
            WireContent::Deleted(_) => BLOCK_ITEM_DELETED_REF_NUMBER,
            WireContent::Doc(_) => BLOCK_ITEM_DOC_REF_NUMBER,
            WireContent::Json(_) => BLOCK_ITEM_JSON_REF_NUMBER,
            WireContent::Embed(_) => BLOCK_ITEM_EMBED_REF_NUMBER,
            WireContent::Format(_, _) => BLOCK_ITEM_FORMAT_REF_NUMBER,
            WireContent::String(_) => BLOCK_ITEM_STRING_REF_NUMBER,
            WireContent::Type(_) => BLOCK_ITEM_TYPE_REF_NUMBER,
        }
    }

    pub(crate) fn len_utf16(&self) -> u32 {
        match self {
            WireContent::Deleted(len) => *len,
            WireContent::String(s) => s.len_utf16() as u32,
            WireContent::Any(v) => v.len() as u32,
            WireContent::Json(v) => v.len() as u32,
            WireContent::Binary(_)
            | WireContent::Doc(_)
            | WireContent::Embed(_)
            | WireContent::Format(_, _)
            | WireContent::Type(_) => 1,
        }
    }

    pub(crate) fn decode_with_limits<D: Decoder>(
        decoder: &mut D,
        ref_num: u8,
        limits: &DecodeLimits,
    ) -> Result<Self, Error> {
        match ref_num & 0b1111 {
            BLOCK_ITEM_DELETED_REF_NUMBER => Ok(WireContent::Deleted(decoder.read_len()?)),
            BLOCK_ITEM_JSON_REF_NUMBER => {
                let len = decoder.read_len()? as usize;
                if len > limits.max_any_entries || len > limits.max_decoded_elements {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                let mut buf = Vec::new();
                buf.try_reserve(len.min(1024))?;
                for _ in 0..len {
                    let s = decoder.read_string()?;
                    if s.len() > limits.max_string_bytes {
                        return Err(Error::Malformed(MalformedKind::LimitExceeded));
                    }
                    buf.push(s.to_owned());
                }
                Ok(WireContent::Json(buf))
            }
            BLOCK_ITEM_BINARY_REF_NUMBER => {
                let bytes = decoder.read_buf()?;
                if bytes.len() > limits.max_binary_bytes {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                Ok(WireContent::Binary(bytes.to_owned()))
            }
            BLOCK_ITEM_STRING_REF_NUMBER => {
                let s = decoder.read_string()?;
                if s.len() > limits.max_string_bytes {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                Ok(WireContent::String(s.into()))
            }
            BLOCK_ITEM_EMBED_REF_NUMBER => Ok(WireContent::Embed(Box::new(
                decoder.read_json_with_limits(limits)?,
            ))),
            BLOCK_ITEM_FORMAT_REF_NUMBER => {
                let key = decoder.read_key()?;
                if key.len() > limits.max_string_bytes {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                let val = decoder.read_json_with_limits(limits)?;
                Ok(WireContent::Format(key, Box::new(val)))
            }
            BLOCK_ITEM_TYPE_REF_NUMBER => {
                let type_ref = TypeRef::decode(decoder)?;
                if let TypeRef::XmlElement(name) = &type_ref
                    && name.len() > limits.max_string_bytes {
                        return Err(Error::Malformed(MalformedKind::LimitExceeded));
                    }
                Ok(WireContent::Type(type_ref))
            }
            BLOCK_ITEM_ANY_REF_NUMBER => {
                let len = decoder.read_len()? as usize;
                if len > limits.max_any_entries || len > limits.max_decoded_elements {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                let mut values = Vec::new();
                values.try_reserve(len.min(1024))?;
                for _ in 0..len {
                    values.push(decoder.read_any_with_limits(limits)?);
                }
                Ok(WireContent::Any(values))
            }
            BLOCK_ITEM_DOC_REF_NUMBER => {
                let mut options = Options::decode(decoder)?;
                if options.guid.len() > limits.max_string_bytes {
                    return Err(Error::Malformed(MalformedKind::LimitExceeded));
                }
                if let Some(collection_id) = &options.collection_id
                    && collection_id.len() > limits.max_string_bytes {
                        return Err(Error::Malformed(MalformedKind::LimitExceeded));
                    }
                options.should_load = options.should_load || options.auto_load;
                Ok(WireContent::Doc(options))
            }
            _ => Err(Error::UnexpectedValue),
        }
    }

    fn encode_slice<E: Encoder>(&self, encoder: &mut E, start: u32, end: u32) {
        match self {
            WireContent::Deleted(_) => encoder.write_len(end - start + 1),
            WireContent::Binary(buf) => encoder.write_buf(buf),
            WireContent::String(s) => {
                let slice = if start != 0 {
                    let (_, right) = split_str(s, start as usize, OffsetKind::Utf16);
                    right
                } else {
                    Cow::Borrowed(s.as_str())
                };
                let slice = if end as usize + 1 < s.len_utf16() {
                    let (left, _) =
                        split_str(&slice, (end - start + 1) as usize, OffsetKind::Utf16);
                    Cow::Owned(left.into_owned())
                } else {
                    slice
                };
                encoder.write_string(&slice)
            }
            WireContent::Embed(s) => encoder.write_json(s),
            WireContent::Json(s) => {
                encoder.write_len(end - start + 1);
                for i in start..=end {
                    encoder.write_string(s[i as usize].as_str())
                }
            }
            WireContent::Format(k, v) => {
                encoder.write_key(k.as_ref());
                encoder.write_json(v.as_ref());
            }
            WireContent::Type(type_ref) => {
                type_ref.encode(encoder);
            }
            WireContent::Any(any) => {
                encoder.write_len(end - start + 1);
                for i in start..=end {
                    encoder.write_any(&any[i as usize]);
                }
            }
            WireContent::Doc(options) => options.encode(encoder),
        }
    }

    fn splice(&mut self, offset: usize) -> Option<WireContent> {
        match self {
            WireContent::Any(value) => {
                let (left, right) = value.split_at(offset);
                let left = left.to_vec();
                let right = right.to_vec();
                *self = WireContent::Any(left);
                Some(WireContent::Any(right))
            }
            WireContent::String(string) => {
                let (left, right) = split_str(string, offset, OffsetKind::Utf16);
                let left: SplittableString = left.as_ref().into();
                let right: SplittableString = right.as_ref().into();
                *self = WireContent::String(left);
                Some(WireContent::String(right))
            }
            WireContent::Deleted(len) => {
                let right = WireContent::Deleted(*len - offset as u32);
                *len = offset as u32;
                Some(right)
            }
            WireContent::Json(value) => {
                let (left, right) = value.split_at(offset);
                let left = left.to_vec();
                let right = right.to_vec();
                *self = WireContent::Json(left);
                Some(WireContent::Json(right))
            }
            _ => None,
        }
    }

    fn into_live_content(self) -> ItemContent {
        match self {
            WireContent::Any(v) => ItemContent::Any(v),
            WireContent::Binary(v) => ItemContent::Binary(v),
            WireContent::Deleted(len) => ItemContent::Deleted(len),
            WireContent::Doc(options) => ItemContent::Doc(Doc::with_options(options)),
            WireContent::Json(v) => ItemContent::JSON(v),
            WireContent::Embed(v) => ItemContent::Embed(*v),
            WireContent::Format(k, v) => ItemContent::Format(k, v),
            WireContent::String(s) => ItemContent::String(s),
            WireContent::Type(type_ref) => ItemContent::Type(Branch::new(type_ref)),
        }
    }

    fn any_nesting_depth(&self) -> usize {
        match self {
            WireContent::Any(values) => values.iter().map(Any::nesting_depth).max().unwrap_or(0),
            WireContent::Embed(val) | WireContent::Format(_, val) => val.nesting_depth(),
            _ => 0,
        }
    }
}

/// Wire-level unintegrated item held inside [`Update`].
#[derive(Debug, Clone)]
pub(crate) struct WireItem {
    pub(crate) id: ID,
    pub(crate) len: u32,
    pub(crate) origin: Option<ID>,
    pub(crate) right_origin: Option<ID>,
    pub(crate) parent: WireParent,
    pub(crate) parent_sub: Option<Arc<str>>,
    pub(crate) content: WireContent,
}

impl WireItem {
    pub(crate) fn new(
        id: ID,
        origin: Option<ID>,
        right_origin: Option<ID>,
        parent: WireParent,
        parent_sub: Option<Arc<str>>,
        content: WireContent,
    ) -> Option<Box<Self>> {
        let len = content.len_utf16();
        if len == 0 {
            return None;
        }
        Some(Box::new(Self {
            id,
            len,
            origin,
            right_origin,
            parent,
            parent_sub,
            content,
        }))
    }

    #[inline]
    pub(crate) fn is_deleted(&self) -> bool {
        matches!(self.content, WireContent::Deleted(_))
    }

    fn info(&self) -> u8 {
        let mut info = self.content.get_ref_number() & 0b1111;
        if self.origin.is_some() {
            info |= HAS_ORIGIN;
        }
        if self.right_origin.is_some() {
            info |= HAS_RIGHT_ORIGIN;
        }
        if self.parent_sub.is_some() {
            info |= HAS_PARENT_SUB;
        }
        info
    }

    fn encode_with_offset<E: Encoder>(&self, encoder: &mut E, offset: u32) {
        let mut info = self.info();
        let origin = if offset == 0 {
            self.origin
        } else {
            Some(ID::new(self.id.client, self.id.clock + offset - 1))
        };
        if origin.is_some() {
            info |= HAS_ORIGIN;
        }
        let cant_copy_parent_info = info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0;
        encoder.write_info(info);
        if let Some(origin_id) = origin {
            encoder.write_left_id(&origin_id);
        }
        if let Some(right_origin_id) = self.right_origin.as_ref() {
            encoder.write_right_id(right_origin_id);
        }
        if cant_copy_parent_info {
            match &self.parent {
                WireParent::Named(name) => {
                    encoder.write_parent_info(true);
                    encoder.write_string(name);
                }
                WireParent::ID(id) => {
                    encoder.write_parent_info(false);
                    encoder.write_left_id(id);
                }
                WireParent::Unknown => {
                    panic!("Couldn't get item's parent")
                }
            }
            if let Some(parent_sub) = self.parent_sub.as_ref() {
                encoder.write_string(parent_sub.as_ref());
            }
        }
        self.content.encode_slice(encoder, offset, self.len - 1);
    }

    fn split_off(&mut self, offset: u32) -> Option<Box<WireItem>> {
        if offset == 0 || offset >= self.len {
            return None;
        }
        let client = self.id.client;
        let clock = self.id.clock;
        let len = self.len;
        let content = self.content.splice(offset as usize)?;
        self.len = offset;
        Some(Box::new(WireItem {
            id: ID::new(client, clock + offset),
            len: len - offset,
            origin: Some(ID::new(client, clock + offset - 1)),
            right_origin: self.right_origin,
            content,
            parent: self.parent.clone(),
            parent_sub: self.parent_sub.clone(),
        }))
    }

    pub(crate) fn into_live_item(self) -> Box<Item> {
        Item::new(
            self.id,
            None,
            self.origin,
            None,
            self.right_origin,
            self.parent.into_type_ptr(),
            self.parent_sub,
            self.content.into_live_content(),
        )
        .expect("WireItem always has non-zero length")
    }
}

/// Wire-level unintegrated block held inside [`Update`].
#[derive(Debug, Clone)]
pub(crate) enum WireBlock {
    Item(Box<WireItem>),
    Skip(BlockRange),
    GC(BlockRange),
}

impl From<Box<WireItem>> for WireBlock {
    fn from(item: Box<WireItem>) -> Self {
        WireBlock::Item(item)
    }
}

impl PartialEq for WireBlock {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (WireBlock::Item(a), WireBlock::Item(b)) => a.id == b.id,
            (WireBlock::GC(a), WireBlock::GC(b)) => a == b,
            (WireBlock::Skip(a), WireBlock::Skip(b)) => a == b,
            _ => false,
        }
    }
}

impl WireBlock {
    #[inline]
    pub(crate) fn id(&self) -> ID {
        match self {
            WireBlock::Item(item) => item.id,
            WireBlock::GC(r) | WireBlock::Skip(r) => r.id(),
        }
    }

    #[inline]
    pub(crate) fn client(&self) -> ClientID {
        match self {
            WireBlock::Item(item) => item.id.client,
            WireBlock::GC(r) | WireBlock::Skip(r) => r.client,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> u32 {
        match self {
            WireBlock::Item(item) => item.len,
            WireBlock::GC(r) | WireBlock::Skip(r) => r.len,
        }
    }

    #[inline]
    pub(crate) fn clock_start(&self) -> u32 {
        self.id().clock
    }

    #[inline]
    pub(crate) fn next_clock(&self) -> u32 {
        self.id().clock + self.len()
    }

    #[inline]
    pub(crate) fn clock_range(&self) -> (u32, u32) {
        let start = self.id().clock;
        (start, start + self.len() - 1)
    }

    #[inline]
    pub(crate) fn range(&self) -> BlockRange {
        match self {
            WireBlock::Item(item) => BlockRange::new(item.id, item.len),
            WireBlock::GC(r) | WireBlock::Skip(r) => *r,
        }
    }

    #[inline]
    pub(crate) fn is_skip(&self) -> bool {
        matches!(self, WireBlock::Skip(_))
    }

    pub(crate) fn try_squash(&mut self, other: &WireBlock) -> bool {
        match (self, other) {
            (WireBlock::Skip(a), WireBlock::Skip(b)) | (WireBlock::GC(a), WireBlock::GC(b)) => {
                if a.client == b.client && a.clock.checked_add(a.len) == Some(b.clock)
                    && let Some(new_len) = a.len.checked_add(b.len) {
                        a.len = new_len;
                        return true;
                    }
                false
            }
            _ => false,
        }
    }

    pub(crate) fn splice(&mut self, offset: u32) -> Option<Self> {
        if offset == 0 {
            return None;
        }
        match self {
            WireBlock::Item(x) => Some(WireBlock::Item(x.split_off(offset)?)),
            WireBlock::Skip(x) => Some(WireBlock::Skip(x.slice(offset))),
            WireBlock::GC(x) => Some(WireBlock::GC(x.slice(offset))),
        }
    }

    pub(crate) fn encode_with_offset<E: Encoder>(&self, encoder: &mut E, offset: u32) {
        match self {
            WireBlock::Item(item) => item.encode_with_offset(encoder, offset),
            WireBlock::Skip(x) => {
                encoder.write_info(BLOCK_SKIP_REF_NUMBER);
                encoder.write_var(x.len - offset);
            }
            WireBlock::GC(x) => {
                encoder.write_info(BLOCK_GC_REF_NUMBER);
                encoder.write_len(x.len - offset);
            }
        }
    }

    pub(crate) fn into_live_block(self) -> Block {
        match self {
            WireBlock::Item(item) => Block::Item(item.into_live_item()),
            WireBlock::Skip(r) => Block::Skip(r),
            WireBlock::GC(r) => Block::GC(r),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct BlockSet {
    pub(crate) clients: HashMap<ClientID, VecDeque<WireBlock>, BuildHasherDefault<ClientHasher>>,
}

impl BlockSet {
    pub(crate) fn add_block(&mut self, block: WireBlock) {
        let e = self.clients.entry(block.client()).or_default();
        e.push_back(block);
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// Returns an iterator that allows a traversal of all the blocks
    /// which consist into this [Update].
    pub(crate) fn into_blocks(self, ignore_skip: bool) -> IntoBlocks {
        IntoBlocks::new(self, ignore_skip)
    }

    #[allow(dead_code)]
    pub fn as_id_set(&self) -> IdSet {
        let mut inserts = IdSet::default();

        for (client, blocks) in self.clients.iter() {
            let mut last_clock = 0;
            let mut last_len = 0;
            for block in blocks {
                if block.is_skip() {
                    continue;
                }
                let clock = block.clock_start();
                if last_clock + last_len == clock {
                    // default case: extend prev entry
                    last_len += block.len();
                } else {
                    if last_len > 0 {
                        inserts.insert(ID::new(*client, last_clock), last_len);
                    }
                    last_clock = clock;
                    last_len = block.len();
                }
            }
            inserts.insert(ID::new(*client, last_clock), last_len);
        }

        inserts
    }

    pub fn exclude(&mut self, exclude: &IdSet) {
        let client_ids: Vec<ClientID> = if self.clients.len() < exclude.len() {
            self.clients.keys().copied().collect()
        } else {
            exclude.client_ids().collect()
        };
        for client_id in client_ids {
            let (Some(id_range), Some(structs)) =
                (exclude.get(&client_id), self.clients.get_mut(&client_id))
            else {
                continue;
            };
            if structs.is_empty() {
                continue;
            }
            let clock_start = structs.front().unwrap().clock_start();
            for (range, _) in id_range.iter() {
                // Splitting a block shortens it in place and inserts the remainder after it, so
                // the last block must be read again in every iteration.
                let clock_end = structs.back().unwrap().next_clock();
                // only exclude the part of the range that overlaps with the blocks
                let start = range.start.max(clock_start);
                let end = range.end.min(clock_end);
                if start >= clock_end {
                    break; // ranges are sorted: the remaining ones don't overlap either
                }
                if start >= end {
                    continue;
                }
                let start_index = Self::split_at(structs, start);
                let end_index = if end < clock_end {
                    Self::split_at(structs, end)
                } else {
                    structs.len()
                };
                structs[start_index] =
                    WireBlock::Skip(BlockRange::new(ID::new(client_id, start), end - start));
                if end_index - start_index > 1 {
                    structs.drain((start_index + 1)..end_index);
                }
            }
        }
    }

    fn split_at(blocks: &mut VecDeque<WireBlock>, clock: u32) -> usize {
        let Some(mut index) = Self::find_index(blocks, clock) else {
            return blocks.len();
        };
        let block = &mut blocks[index];
        let block_clock = block.clock_start();
        if let Some(right) = block.splice(clock - block_clock) {
            index += 1;
            blocks.insert(index, right);
        }
        index
    }

    fn find_index(blocks: &VecDeque<WireBlock>, clock: u32) -> Option<usize> {
        if blocks.is_empty() {
            return None;
        }
        let last_idx = blocks.len() - 1;
        let (last_start, last_end) = blocks[last_idx].clock_range();
        if clock > last_end {
            return None;
        }
        if clock >= last_start {
            return Some(last_idx);
        }
        let mut left = 0usize;
        let mut right = last_idx;
        while left < right {
            let mid = left + (right - left) / 2;
            let (start, end) = blocks[mid].clock_range();
            if clock < start {
                right = mid;
            } else if clock > end {
                left = mid + 1;
            } else {
                return Some(mid);
            }
        }
        None
    }
}

/// Lightweight structural metadata summary of a decoded [`Update`], computed without allocating
/// a [`Doc`]. Enables servers to inspect, validate, and classify incoming updates before
/// integrating them into a live document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSummary {
    /// Per-client `(min_clock, max_clock_end)` bounds covered by non-skip blocks in this update.
    pub client_ranges: BTreeMap<ClientID, (u32, u32)>,
    /// Total number of blocks (items, GC ranges, and skip ranges) in this update.
    pub block_count: usize,
    /// Total number of item blocks in this update (excluding skip and GC ranges).
    pub item_count: usize,
    /// Whether this update carries a non-empty delete set.
    pub has_delete_set: bool,
    /// Total number of ranges across all clients in the delete set.
    pub delete_range_count: usize,
    /// Maximum nesting depth observed across both parent-ID chains within the update
    /// and nested [`Any`] payloads.
    pub max_nesting_depth: usize,
}

/// Update type which contains an information about all decoded blocks which are incoming from a
/// remote peer. Since these blocks are not yet integrated into current document's block store,
/// they still may require repairing before doing so as they don't contain full data about their
/// relations.
///
/// Decoded updates store pure wire values without live document or observer handles, so `Update`
/// is unconditionally `Send + Sync` regardless of crate feature flags.
#[derive(Default, PartialEq)]
pub struct Update {
    pub(crate) blocks: BlockSet,
    pub(crate) delete_set: IdSet,
}

impl Update {
    /// Binary containing an empty update, serialized via lib0 version 1 encoder.
    pub const EMPTY_V1: &'static [u8] = &[0, 0];

    /// Binary containing an empty update, serialized via lib0 version 2 encoder.
    pub const EMPTY_V2: &'static [u8] = &[0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];

    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes an [`Update`] from any lib0 decoder while enforcing [`DecodeLimits`].
    pub fn decode_with_limits<D: Decoder>(
        decoder: &mut D,
        limits: &DecodeLimits,
    ) -> Result<Self, Error> {
        let clients_len = decoder.read_var::<u32>()? as usize;
        if clients_len > limits.max_clients || clients_len > limits.max_decoded_elements {
            return Err(Error::Malformed(MalformedKind::LimitExceeded));
        }
        let mut clients = HashMap::with_hasher(BuildHasherDefault::default());
        clients.try_reserve(clients_len.min(1024))?;

        let mut blocks = BlockSet { clients };
        let mut total_blocks = 0usize;
        for _ in 0..clients_len {
            let blocks_len = decoder.read_var::<u32>()? as usize;
            total_blocks = total_blocks
                .checked_add(blocks_len)
                .filter(|&n| n <= limits.max_blocks && n <= limits.max_decoded_elements)
                .ok_or(Error::Malformed(MalformedKind::LimitExceeded))?;

            let client = decoder.read_client()?;
            let mut clock: u32 = decoder.read_var()?;
            if blocks_len == 0 {
                continue;
            }
            let already_seen = blocks.clients.contains_key(&client);
            let mut client_blocks = VecDeque::new();
            client_blocks.try_reserve(blocks_len.min(1024))?;

            for _ in 0..blocks_len {
                let id = ID::new(client, clock);
                if let Some(block) = Self::decode_block(id, decoder, limits)? {
                    if already_seen {
                        return Err(Error::Malformed(MalformedKind::DuplicateClient));
                    }
                    clock = clock
                        .checked_add(block.len())
                        .ok_or(Error::Malformed(MalformedKind::ClockOverflow))?;
                    client_blocks.push_back(block);
                }
            }
            if !client_blocks.is_empty() {
                blocks.clients.insert(client, client_blocks);
            }
        }
        let delete_set = IdSet::decode_with_limits(decoder, limits)?;
        Ok(Update { blocks, delete_set })
    }

    /// Decodes a lib0 v1 [`Update`] while enforcing [`DecodeLimits`], including optional
    /// strict rejection of trailing unconsumed bytes.
    pub fn decode_v1_with_limits(data: &[u8], limits: &DecodeLimits) -> Result<Self, Error> {
        let mut decoder = DecoderV1::from(data);
        let update = Self::decode_with_limits(&mut decoder, limits)?;
        if limits.reject_trailing_bytes && decoder.has_trailing_bytes() {
            return Err(Error::Malformed(MalformedKind::TrailingBytes));
        }
        Ok(update)
    }

    /// Decodes a lib0 v2 [`Update`] while enforcing [`DecodeLimits`], including the V2 RLE
    /// decoded-element budget and optional strict rejection of trailing unconsumed bytes.
    pub fn decode_v2_with_limits(data: &[u8], limits: &DecodeLimits) -> Result<Self, Error> {
        let mut decoder = DecoderV2::with_element_limit(Cursor::new(data), limits.max_decoded_elements)?;
        let update = Self::decode_with_limits(&mut decoder, limits)?;
        if limits.reject_trailing_bytes && decoder.has_trailing_bytes() {
            return Err(Error::Malformed(MalformedKind::TrailingBytes));
        }
        Ok(update)
    }

    /// Computes a lightweight [`UpdateSummary`] without allocating a [`Doc`].
    pub fn summary(&self) -> UpdateSummary {
        let mut client_ranges: BTreeMap<ClientID, (u32, u32)> = BTreeMap::new();
        let mut block_count = 0usize;
        let mut item_count = 0usize;
        let mut max_nesting_depth = 0usize;
        let mut parent_by_id: HashMap<ID, ID> = HashMap::new();

        for (&client, blocks) in self.blocks.clients.iter() {
            for block in blocks.iter() {
                block_count += 1;
                if !block.is_skip() {
                    let start = block.clock_start();
                    let end = start.saturating_add(block.len());
                    client_ranges
                        .entry(client)
                        .and_modify(|(min_c, max_c)| {
                            if start < *min_c {
                                *min_c = start;
                            }
                            if end > *max_c {
                                *max_c = end;
                            }
                        })
                        .or_insert((start, end));
                }
                if let WireBlock::Item(item) = block {
                    item_count += 1;
                    let any_depth = item.content.any_nesting_depth();
                    if any_depth > max_nesting_depth {
                        max_nesting_depth = any_depth;
                    }
                    if let WireParent::ID(parent_id) = item.parent {
                        parent_by_id.insert(item.id, parent_id);
                    }
                }
            }
        }

        // Iteratively compute maximum parent-ID chain depth with memoization and cycle protection.
        let mut depth_memo: HashMap<ID, usize> = HashMap::with_capacity(parent_by_id.len());
        let mut path: Vec<ID> = Vec::new();
        for &start_id in parent_by_id.keys() {
            if depth_memo.contains_key(&start_id) {
                continue;
            }
            path.clear();
            let mut curr = start_id;
            let base_depth;
            loop {
                if let Some(&cached) = depth_memo.get(&curr) {
                    base_depth = cached;
                    break;
                }
                if path.contains(&curr) {
                    // Cycle in adversarial wire input: break safely without looping forever.
                    base_depth = 0;
                    break;
                }
                path.push(curr);
                match parent_by_id.get(&curr) {
                    Some(&parent_id) => curr = parent_id,
                    None => {
                        base_depth = 0;
                        break;
                    }
                }
            }
            for (i, &node) in path.iter().rev().enumerate() {
                let d = base_depth + i + 1;
                depth_memo.insert(node, d);
                if d > max_nesting_depth {
                    max_nesting_depth = d;
                }
            }
        }

        let delete_range_count = self.delete_set.iter().map(|(_, r)| r.len()).sum();

        UpdateSummary {
            client_ranges,
            block_count,
            item_count,
            has_delete_set: !self.delete_set.is_empty(),
            delete_range_count,
            max_nesting_depth,
        }
    }

    /// Check if current update is empty.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.delete_set.is_empty()
    }

    /// Check if current update has changes that add new information to a document with given state.
    pub fn extends(&self, state_vector: &StateVector) -> bool {
        for (client_id, blocks) in self.blocks.clients.iter() {
            let clock = state_vector.get(client_id);
            let iter = blocks.iter();
            for block in iter {
                let range = block.range();
                if range.clock <= clock && range.clock + range.len > clock {
                    // this block overlaps or extends current state. It must NOT be Skip
                    // in order to introduce any new changes
                    if !block.is_skip() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Returns a state vector representing an upper bound of client clocks included by blocks
    /// stored in current update.
    pub fn state_vector(&self) -> StateVector {
        let mut sv = StateVector::default();
        for (&client, blocks) in self.blocks.clients.iter() {
            let mut last_clock = 0;
            if !blocks.is_empty() {
                for block in blocks.iter() {
                    if block.is_skip() {
                        break;
                    } else {
                        let range = block.range();
                        if range.clock == last_clock {
                            last_clock = range.clock + range.len;
                        } else {
                            break;
                        }
                    }
                }
                if last_clock != 0 {
                    sv.set_max(client, last_clock);
                }
            }
        }
        sv
    }

    /// Returns a state vector representing a lower bound of client clocks included by blocks
    /// stored in current update.
    pub fn state_vector_lower(&self) -> StateVector {
        let mut sv = StateVector::default();
        for (&client, blocks) in self.blocks.clients.iter() {
            for block in blocks.iter() {
                if !block.is_skip() {
                    let clock = block.id().clock;
                    sv.set_max(client, clock);
                    break;
                }
            }
        }
        sv
    }

    /// Returns an [IdSet] representing all blocks inserted by this update.
    /// It contains ids of all blocks inserted by this update.
    /// If `include_deleted` flag is set, result will include GC'ed blocks and ones that were
    /// inserted but softly deleted.
    pub fn insertions(&self, include_deleted: bool) -> IdSet {
        let mut insertions = IdSet::default();
        for blocks in self.blocks.clients.values() {
            for block in blocks.iter() {
                match block {
                    WireBlock::Item(item) if include_deleted || !item.is_deleted() => {
                        insertions.insert(item.id, item.len);
                    }
                    WireBlock::GC(range) if include_deleted => {
                        insertions.insert(range.id(), range.len);
                    }
                    _ => {}
                }
            }
        }
        insertions
    }

    /// Returns a delete set associated with current update.
    pub fn delete_set(&self) -> &IdSet {
        &self.delete_set
    }

    /// Merges another update into current one. Their blocks and delete sets are deduplicated and reordered.
    pub fn merge(&mut self, other: Self) {
        let current = std::mem::take(self);
        *self = Update::merge_updates([current, other]);
    }

    /// Integrates current update into a block store referenced by a given transaction.
    /// If entire integration process was successful a `None` value is returned. Otherwise a
    /// pending update object is returned which contains blocks that couldn't be integrated, most
    /// likely because there were missing blocks that are used as a dependencies of other blocks
    /// contained in this update.
    #[allow(clippy::type_complexity)]
    pub(crate) fn integrate(
        &mut self,
        txn: &mut TransactionMut,
    ) -> Result<(Option<PendingUpdate>, Option<Update>, std::collections::HashSet<ClientID>), UpdateError> {
        let mut integrated_clients = std::collections::HashSet::new();
        let remaining_blocks = if self.blocks.is_empty() {
            None
        } else {
            let mut picker = BlockPicker::new(&mut self.blocks);
            let mut next = picker.next();
            while let Some(stack_head) = next {
                if !stack_head.is_skip() {
                    let id = stack_head.id();
                    let len = stack_head.len();
                    let Some(block_end) = id.clock.checked_add(len) else {
                        next = picker.next();
                        continue;
                    };
                    let local_clock = txn.store.blocks.get_clock(&id.client);
                    if id.clock < local_clock
                        && !txn.store.blocks.is_covered_by_skip(&id, block_end)
                    {
                        // Skip blocks overlapping already-integrated non-Skip content.
                        next = picker.next();
                        continue;
                    }

                    if let Some(missing) = Self::missing_dependency(&stack_head, &txn.store) {
                        next =
                            picker.switch(stack_head, &missing, |c| txn.store.blocks.get_clock(c));
                        continue;
                    } else {
                        // Block has no missing dependencies, therefore we can materialize and
                        // integrate it right away.
                        let mut live_block = stack_head.into_live_block();
                        Self::resolve_links(&mut live_block, &mut txn.store)?;
                        let local_clock = txn.store.blocks.get_clock(&id.client);
                        if id.clock > local_clock {
                            // Block was sent out of order (previous blocks from the same client are
                            // missing), however since it has no dependency on them, it's still safe
                            // to integrate. For that we prepend the missing hole with a Skip block.
                            txn.integrate_skip(
                                BlockRange::new(
                                    ID::new(id.client, local_clock),
                                    id.clock - local_clock,
                                ),
                                0,
                            );
                        } else if id.clock < local_clock
                            && !txn.store.blocks.is_covered_by_skip(&id, block_end)
                        {
                            next = picker.next();
                            continue;
                        }
                        txn.integrate(live_block, 0);
                        integrated_clients.insert(id.client);
                    }
                }
                next = picker.next();
            }
            picker.pending()
        };

        let remaining_ds = txn.apply_delete(&self.delete_set).map(|ds| {
            let mut update = Update::new();
            update.delete_set = ds;
            update
        });

        Ok((remaining_blocks, remaining_ds, integrated_clients))
    }

    fn missing_dependency(block: &WireBlock, store: &Store) -> Option<ClientID> {
        if let WireBlock::Item(item) = block {
            if let Some(origin_left) = &item.origin
                && store.blocks.is_missing(origin_left) {
                    return Some(origin_left.client);
                }

            if let Some(origin_right) = &item.right_origin
                && store.blocks.is_missing(origin_right) {
                    return Some(origin_right.client);
                }

            if let WireParent::ID(parent_id) = &item.parent
                && store.blocks.is_missing(parent_id) {
                    return Some(parent_id.client);
                }

            #[cfg(feature = "weak")]
            if let WireContent::Type(crate::types::TypeRef::WeakLink(source)) = &item.content {
                let start = source.quote_start.id();
                let end = source.quote_end.id();
                if let Some(start) = start
                    && store.blocks.is_missing(start) {
                        return Some(start.client);
                    }
                if start != end
                    && let Some(end) = &source.quote_end.id()
                        && store.blocks.is_missing(end) {
                            return Some(end.client);
                        }
            }
        }
        None
    }

    fn resolve_links(block: &mut Block, store: &mut Store) -> Result<(), UpdateError> {
        if let Block::Item(item) = block {
            if let Some(origin) = item.origin.as_ref() {
                item.left = store
                    .blocks
                    .get_item_clean_end(origin)
                    .map(|slice| store.materialize(slice));
            }

            if let Some(origin) = item.right_origin.as_ref() {
                item.right = store
                    .blocks
                    .get_item_clean_start(origin)
                    .map(|slice| store.materialize(slice));
            }

            // Yjs Item.getMissing parity: if either origin resolved to a GC block (all
            // dependencies are present yet get_item returned None), or if left and right
            // neighbors belong to different parents / map keys, mark parent as Unknown so
            // integrate_item garbage-collects this item instead of linking across parents.
            let gc_origin = (item.origin.is_some() && item.left.is_none())
                || (item.right_origin.is_some() && item.right.is_none());
            let mismatched_neighbors = match (item.left, item.right) {
                (Some(left), Some(right)) => {
                    left.parent != right.parent || left.parent_sub != right.parent_sub
                }
                _ => false,
            };
            if gc_origin || mismatched_neighbors {
                item.left = None;
                item.right = None;
                item.parent = TypePtr::Unknown;
                return Ok(());
            }

            item.parent = match &item.parent {
                TypePtr::Branch(branch_ptr) => TypePtr::Branch(*branch_ptr),
                TypePtr::Unknown => match (item.left, item.right) {
                    (Some(left), _) if left.parent != TypePtr::Unknown => {
                        item.parent_sub = left.parent_sub.clone();
                        left.parent.clone()
                    }
                    (_, Some(right)) if right.parent != TypePtr::Unknown => {
                        item.parent_sub = right.parent_sub.clone();
                        right.parent.clone()
                    }
                    _ => TypePtr::Unknown,
                },
                TypePtr::Named(name) => {
                    let branch = store.get_or_create_type(name.clone(), TypeRef::Undefined);
                    TypePtr::Branch(branch)
                }
                TypePtr::ID(id) => {
                    let ptr = store.blocks.get_item(id);
                    if let Some(item) = ptr {
                        match &item.content {
                            ItemContent::Type(branch) => {
                                TypePtr::Branch(BranchPtr::from(branch.as_ref()))
                            }
                            ItemContent::Deleted(_) => TypePtr::Unknown,
                            other => {
                                return Err(UpdateError::InvalidParent(
                                    *id,
                                    other.get_ref_number(),
                                ))
                            }
                        }
                    } else {
                        TypePtr::Unknown
                    }
                }
            };
        }
        Ok(())
    }

    fn decode_block<D: Decoder>(
        id: ID,
        decoder: &mut D,
        limits: &DecodeLimits,
    ) -> Result<Option<WireBlock>, Error> {
        let info = decoder.read_info()?;
        match info {
            BLOCK_SKIP_REF_NUMBER => {
                let len: u32 = decoder.read_var()?;
                if len == 0 {
                    Err(Error::Malformed(MalformedKind::EmptyBlock))
                } else {
                    Ok(Some(WireBlock::Skip(BlockRange::new(id, len))))
                }
            }
            BLOCK_GC_REF_NUMBER => {
                let len: u32 = decoder.read_len()?;
                if len == 0 {
                    Err(Error::Malformed(MalformedKind::EmptyBlock))
                } else {
                    Ok(Some(WireBlock::GC(BlockRange::new(id, len))))
                }
            }
            info => {
                let cant_copy_parent_info = info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0;
                let origin = if info & HAS_ORIGIN != 0 {
                    Some(decoder.read_left_id()?)
                } else {
                    None
                };
                let right_origin = if info & HAS_RIGHT_ORIGIN != 0 {
                    Some(decoder.read_right_id()?)
                } else {
                    None
                };
                let parent = if cant_copy_parent_info {
                    if decoder.read_parent_info()? {
                        let name = decoder.read_string()?;
                        if name.len() > limits.max_string_bytes {
                            return Err(Error::Malformed(MalformedKind::LimitExceeded));
                        }
                        WireParent::Named(name.into())
                    } else {
                        WireParent::ID(decoder.read_left_id()?)
                    }
                } else {
                    WireParent::Unknown
                };
                let parent_sub: Option<Arc<str>> =
                    if cant_copy_parent_info && (info & HAS_PARENT_SUB != 0) {
                        let sub = decoder.read_string()?;
                        if sub.len() > limits.max_string_bytes {
                            return Err(Error::Malformed(MalformedKind::LimitExceeded));
                        }
                        Some(sub.into())
                    } else {
                        None
                    };
                let content = WireContent::decode_with_limits(decoder, info, limits)?;
                let item = WireItem::new(id, origin, right_origin, parent, parent_sub, content);
                match item {
                    None => Ok(None),
                    Some(item) => Ok(Some(WireBlock::from(item))),
                }
            }
        }
    }

    pub(crate) fn encode_diff<E: Encoder>(&self, remote_sv: &StateVector, encoder: &mut E) {
        let mut clients = HashMap::new();
        for (client, blocks) in self.blocks.clients.iter() {
            let remote_clock = remote_sv.get(client);
            let mut iter = blocks.iter();
            let mut curr = iter.next();
            while let Some(block) = curr {
                if block.is_skip() {
                    curr = iter.next();
                } else if block.id().clock + block.len() > remote_clock {
                    let e = clients.entry(*client).or_insert_with(|| (0, Vec::new()));
                    e.0 = (remote_clock as i64 - block.id().clock as i64).max(0) as u32;
                    e.1.push(block);
                    curr = iter.next();
                    while let Some(block) = curr {
                        e.1.push(block);
                        curr = iter.next();
                    }
                } else {
                    // read until something new comes up
                    curr = iter.next();
                }
            }
        }

        // Write higher clients first ⇒ sort by clientID & clock and remove decoders without content
        let mut sorted_clients: Vec<_> =
            clients.iter().filter(|(_, (_, q))| !q.is_empty()).collect();
        sorted_clients.sort_by(|&(x_id, _), &(y_id, _)| y_id.cmp(x_id));

        // finish lazy struct writing
        encoder.write_var(sorted_clients.len());
        for (&client, (offset, blocks)) in sorted_clients {
            encoder.write_var(blocks.len());
            encoder.write_client(client);

            let block = blocks[0];
            encoder.write_var(block.id().clock + offset);
            block.encode_with_offset(encoder, *offset);
            for block in &blocks[1..] {
                block.encode_with_offset(encoder, 0);
            }
        }
        self.delete_set.encode(encoder)
    }

    pub fn merge_updates<T>(block_stores: T) -> Update
    where
        T: IntoIterator<Item = Update>,
    {
        let mut result = Update::new();
        let update_blocks: Vec<BlockSet> = block_stores
            .into_iter()
            .map(|update| {
                result.delete_set.merge_with(update.delete_set);
                update.blocks
            })
            .collect();

        let mut lazy_struct_decoders: VecDeque<_> = update_blocks
            .into_iter()
            .filter(|block_store| !block_store.is_empty())
            .map(|update_blocks| {
                let mut memo = update_blocks.into_blocks(true).memoized();
                memo.move_next();
                memo
            })
            .collect();

        let mut curr_write: Option<WireBlock> = None;

        loop {
            {
                lazy_struct_decoders
                    .retain(|lazy_struct_decoder| lazy_struct_decoder.current().is_some());
                lazy_struct_decoders
                    .make_contiguous()
                    .sort_by(|dec1, dec2| {
                        let left = dec1.current().unwrap();
                        let right = dec2.current().unwrap();
                        let lid = left.id();
                        let rid = right.id();
                        fn block_type_rank(b: &WireBlock) -> u8 {
                            match b {
                                WireBlock::Item(_) => 0,
                                WireBlock::GC(_) => 1,
                                WireBlock::Skip(_) => 2,
                            }
                        }
                        match lid.client.cmp(&rid.client) {
                            Ordering::Equal => match lid.clock.cmp(&rid.clock) {
                                Ordering::Equal => {
                                    block_type_rank(left).cmp(&block_type_rank(right))
                                }
                                ordering => ordering,
                            },
                            ordering => ordering.reverse(),
                        }
                    });
            }

            let curr_decoder = match lazy_struct_decoders.iter_mut().next() {
                Some(decoder) => decoder,
                None => break,
            };

            let curr_block = match curr_decoder.current() {
                Some(block) => block,
                None => continue,
            };
            let first_client = curr_block.id().client;
            if let Some(curr_write_block) = curr_write.as_mut() {
                let mut iterated = false;

                let curr_write_last = curr_write_block.id().clock + curr_write_block.len();
                while match curr_decoder.current() {
                    Some(block) => {
                        let last = block.id().clock + block.len();
                        last <= curr_write_last && block.id().client >= curr_write_block.id().client
                    }
                    None => false,
                } {
                    curr_decoder.move_next();
                    iterated = true;
                }

                let curr_block = match curr_decoder.current() {
                    Some(block) => block,
                    None => continue,
                };
                let cid = curr_block.id();
                if cid.client != first_client || (iterated && cid.clock > curr_write_last) {
                    continue;
                }

                if first_client != curr_write_block.id().client {
                    result
                        .blocks
                        .add_block(curr_write.unwrap_or_else(|| unreachable!()));
                    curr_write = curr_decoder.take();
                    curr_decoder.move_next();
                } else if curr_write_last < curr_block.id().clock {
                    let skip = match curr_write.unwrap_or_else(|| unreachable!()) {
                        WireBlock::Skip(mut skip) => {
                            // Extend existing skip only up to the start of curr_block (do not swallow curr_block).
                            skip.len = curr_block.id().clock - skip.clock;
                            skip
                        }
                        other => {
                            result.blocks.add_block(other);
                            let diff = curr_block.id().clock - curr_write_last;
                            BlockRange::new(ID::new(first_client, curr_write_last), diff)
                        }
                    };
                    curr_write = Some(WireBlock::Skip(skip));
                } else {
                    let diff = curr_write_last.saturating_sub(curr_block.id().clock);

                    let mut block_slice = None;
                    if diff > 0 {
                        if let WireBlock::Skip(skip) = curr_write_block {
                            if diff >= skip.len {
                                curr_write = curr_decoder.take();
                                curr_decoder.move_next();
                                continue;
                            }
                            skip.len -= diff;
                        } else {
                            let curr_block = curr_decoder.current_mut().unwrap();
                            if diff >= curr_block.len() {
                                curr_decoder.move_next();
                                continue;
                            }
                            match curr_block.splice(diff) {
                                Some(sliced) => block_slice = Some(sliced),
                                None => {
                                    // Overlapping non-splittable block; keep the already-chosen block.
                                    curr_decoder.move_next();
                                    continue;
                                }
                            }
                        }
                    }

                    let curr_block = block_slice
                        .as_ref()
                        .or(curr_decoder.current())
                        .unwrap_or_else(|| unreachable!());
                    if !curr_write_block.try_squash(curr_block) {
                        result
                            .blocks
                            .add_block(curr_write.unwrap_or_else(|| unreachable!()));
                        curr_write = block_slice.or_else(|| curr_decoder.take());
                    }
                    curr_decoder.move_next();
                }
            } else {
                curr_write = curr_decoder.take();
                curr_decoder.move_next();
            }

            while let Some(next) = curr_decoder.current() {
                let block = curr_write.as_ref().unwrap();
                let nid = next.id();
                if nid.client == first_client && nid.clock == block.id().clock + block.len() {
                    result.blocks.add_block(curr_write.unwrap());
                    curr_write = curr_decoder.take();
                    curr_decoder.move_next();
                } else {
                    break;
                }
            }
        }

        if let Some(block) = curr_write.take() {
            result.blocks.add_block(block);
        }

        result
    }
}

impl Encode for Update {
    #[inline]
    fn encode<E: Encoder>(&self, encoder: &mut E) {
        self.encode_diff(&StateVector::default(), encoder)
    }
}

impl Decode for Update {
    fn decode<D: Decoder>(decoder: &mut D) -> Result<Self, Error> {
        let mut limits = DecodeLimits::unlimited();
        limits.max_depth = Any::DEFAULT_MAX_DEPTH;
        Self::decode_with_limits(decoder, &limits)
    }
}

struct BlockPicker<'a> {
    store: &'a mut BlockSet,
    stack: Vec<WireBlock>,
    /// Order in which clients in `store` should be accessed. Ordered by ClientID asc, works as stack.
    clients: SmallVec<[ClientID; 2]>,
    /// State vector for retrieving clock data about missing updates.
    missing: StateVector,
    /// Blocks from the original update that couldn't be applied.
    unapplicable: BlockSet,
}

impl<'a> BlockPicker<'a> {
    fn new(store: &'a mut BlockSet) -> Self {
        let mut clients: SmallVec<[ClientID; 2]> = store.clients.keys().copied().collect();
        clients.sort_unstable();
        BlockPicker {
            store,
            stack: Vec::new(),
            clients,
            missing: StateVector::default(),
            unapplicable: BlockSet::default(),
        }
    }

    fn next(&mut self) -> Option<WireBlock> {
        if let Some(block) = self.stack.pop() {
            Some(block)
        } else {
            while let Some(client) = self.clients.last().copied() {
                if let Some(blocks) = self.store.clients.get_mut(&client) {
                    if let Some(block) = blocks.pop_front() {
                        return Some(block);
                    } else {
                        self.store.clients.remove(&client);
                        self.clients.pop();
                    }
                } else {
                    self.clients.pop();
                }
            }
            None
        }
    }

    fn switch<F>(
        &mut self,
        current: WireBlock,
        missing: &ClientID,
        missing_clock: F,
    ) -> Option<WireBlock>
    where
        F: Fn(&ClientID) -> u32,
    {
        self.stack.push(current);
        let next = if self.stack.iter().any(|b| b.client() == *missing) {
            None
        } else {
            self.store
                .clients
                .get_mut(missing)
                .and_then(|b| b.pop_front())
        };
        if next.is_some() {
            return next;
        }
        // This update message causally depends on another update message that doesn't exist yet
        self.missing.set_min(*missing, missing_clock(missing));
        for item in self.stack.drain(..).rev() {
            // Preserve any previously stashed unapplicable blocks for this client instead of
            // overwriting them (#780).
            let client = item.client();
            let mut rest = self.store.clients.remove(&client).unwrap_or_default();
            rest.push_front(item);
            match self.unapplicable.clients.entry(client) {
                Entry::Occupied(mut e) => {
                    let existing = e.get_mut();
                    for b in rest {
                        existing.push_back(b);
                    }
                }
                Entry::Vacant(e) => {
                    e.insert(rest);
                }
            }
        }
        self.next()
    }

    fn pending(self) -> Option<PendingUpdate> {
        if self.unapplicable.is_empty() {
            None
        } else {
            Some(PendingUpdate {
                update: Update {
                    blocks: self.unapplicable,
                    delete_set: IdSet::new(),
                },
                missing: self.missing,
            })
        }
    }
}

struct Memo<I: Iterator + ?Sized> {
    current: Option<I::Item>,
    iter: I,
}

impl<I: Iterator> Memo<I> {
    fn current(&self) -> Option<&I::Item> {
        self.current.as_ref()
    }

    fn current_mut(&mut self) -> Option<&mut I::Item> {
        self.current.as_mut()
    }

    fn take(&mut self) -> Option<I::Item> {
        self.current.take()
    }

    fn move_next(&mut self) {
        self.current = self.iter.next();
    }
}

trait Memoizable: Iterator {
    fn memoized(self) -> Memo<Self>;
}

impl<T: Iterator> Memoizable for T {
    fn memoized(self) -> Memo<Self> {
        Memo {
            iter: self,
            current: None,
        }
    }
}

/// A pending update which contains unapplied blocks from the update which created it.
#[derive(Debug, PartialEq)]
pub struct PendingUpdate {
    /// Collection of unapplied blocks.
    pub update: Update,
    /// A state vector that informs about minimal client clock values that need to be satisfied
    /// in order to successfully apply corresponding `update`.
    pub missing: StateVector,
}

impl std::fmt::Debug for Update {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::fmt::Display for Update {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("");
        if !self.blocks.is_empty() {
            s.field("blocks", &self.blocks);
        }
        if !self.delete_set.is_empty() {
            s.field("delete set", &self.delete_set);
        }
        s.finish()
    }
}

pub(crate) struct IntoBlocks {
    current_client: std::vec::IntoIter<(ClientID, VecDeque<WireBlock>)>,
    current_block: Option<std::collections::vec_deque::IntoIter<WireBlock>>,
    ignore_skip: bool,
}

impl IntoBlocks {
    fn new(update: BlockSet, ignore_skip: bool) -> Self {
        let mut client_blocks: Vec<(ClientID, VecDeque<WireBlock>)> =
            update.clients.into_iter().collect();
        // sorting to return higher client ids first
        client_blocks.sort_by_key(|b| std::cmp::Reverse(b.0));
        let mut current_client = client_blocks.into_iter();

        let current_block = current_client.next().map(|(_, v)| v.into_iter());
        IntoBlocks {
            current_client,
            current_block,
            ignore_skip,
        }
    }
}

impl Iterator for IntoBlocks {
    type Item = WireBlock;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(blocks) = self.current_block.as_mut() {
            let block = blocks.next();
            match block {
                Some(WireBlock::Skip(_)) if self.ignore_skip => return self.next(),
                Some(block) => return Some(block),
                None => {}
            }
        }

        if let Some(entry) = self.current_client.next() {
            self.current_block = Some(entry.1.into_iter());
            self.next()
        } else {
            None
        }
    }
}
#[cfg(test)]
mod test {
    use std::collections::{HashMap, VecDeque};
    use std::iter::FromIterator;
    use std::sync::{Arc, Mutex};

    use crate::block::{BlockRange, ClientID};
    use crate::encoding::read::Cursor;
    use crate::transaction::TransactionMut;
    use crate::types::Delta;
    use crate::update::{
        BlockSet, Update, WireBlock, WireContent, WireItem, WireParent, BLOCK_GC_REF_NUMBER,
        BLOCK_SKIP_REF_NUMBER,
    };
    use crate::updates::decoder::{Decode, DecoderV1};
    use crate::updates::encoder::Encode;
    use crate::{
        merge_updates_v1, Any, Doc, GetString, IdSet, Options, ReadTxn, StateVector, Text,
        Transact, WriteTxn, XmlFragment, XmlOut, ID,
    };

    #[test]
    fn update_decode() {
        /* Generated with:

           ```js
           var Y = require('yjs');

           var doc = new Y.Doc()
           var map = doc.getMap()
           map.set('keyB', 'valueB')

           // Merge changes from remote
           var update = Y.encodeStateAsUpdate(doc)
           ```
        */
        let update: &[u8] = &[
            1, 1, 176, 249, 159, 198, 7, 0, 40, 1, 0, 4, 107, 101, 121, 66, 1, 119, 6, 118, 97,
            108, 117, 101, 66, 0,
        ];
        let mut decoder = DecoderV1::from(update);
        let u = Update::decode(&mut decoder).unwrap();

        let id = ID::new(ClientID::new(2026372272), 0);
        let block = u.blocks.clients.get(&id.client).unwrap();
        let expected: Vec<WireBlock> = vec![WireItem::new(
            id,
            None,
            None,
            WireParent::Named("".into()),
            Some("keyB".into()),
            WireContent::Any(vec!["valueB".into()]),
        )
        .unwrap()
        .into()];
        assert_eq!(block, &expected);
    }

    #[test]
    fn update_merge() {
        let d1 = Doc::with_client_id(1);
        let txt1 = d1.get_or_insert_text("test");
        let mut t1 = d1.transact_mut();

        let d2 = Doc::with_client_id(2);
        let txt2 = d2.get_or_insert_text("test");
        let mut t2 = d2.transact_mut();

        txt1.insert(&mut t1, 0, "aaa");
        txt1.insert(&mut t1, 0, "aaa");

        txt2.insert(&mut t2, 0, "bbb");
        txt2.insert(&mut t2, 2, "bbb");

        let binary1 = t1.encode_update_v1();
        let binary2 = t2.encode_update_v1();

        t1.apply_update(Update::decode_v1(binary2.as_slice()).unwrap())
            .unwrap();
        t2.apply_update(Update::decode_v1(binary1.as_slice()).unwrap())
            .unwrap();

        let u1 = Update::decode(&mut DecoderV1::new(Cursor::new(binary1.as_slice()))).unwrap();
        let u2 = Update::decode(&mut DecoderV1::new(Cursor::new(binary2.as_slice()))).unwrap();

        // a crux of our test: merged update upon applying should produce
        // the same output as sequence of updates applied individually
        let u12 = Update::merge_updates(vec![u1, u2]);

        let d3 = Doc::with_client_id(3);
        let txt3 = d3.get_or_insert_text("test");
        let mut t3 = d3.transact_mut();
        t3.apply_update(u12).unwrap();

        let str1 = txt1.get_string(&t1);
        let str2 = txt2.get_string(&t2);
        let str3 = txt3.get_string(&t3);

        assert_eq!(str1, str2);
        assert_eq!(str2, str3);
    }

    #[test]
    fn test_duplicate_updates() {
        let doc = Doc::with_client_id(1);
        let txt = doc.get_or_insert_text("test");
        let mut tr = doc.transact_mut();
        txt.insert(&mut tr, 0, "aaa");

        let binary = tr.encode_update_v1();
        let u1 = decode_update(&binary);
        let u2 = decode_update(&binary);
        let u3 = decode_update(&binary);

        let merged_update = Update::merge_updates(vec![u1, u2]);
        assert_eq!(merged_update, u3);
    }

    #[test]
    fn test_multiple_clients_in_one_update() {
        let binary1 = {
            let doc = Doc::with_client_id(1);
            let txt = doc.get_or_insert_text("test");
            let mut tr = doc.transact_mut();
            txt.insert(&mut tr, 0, "aaa");
            tr.encode_update_v1()
        };
        let binary2 = {
            let doc = Doc::with_client_id(2);
            let txt = doc.get_or_insert_text("test");
            let mut tr = doc.transact_mut();
            txt.insert(&mut tr, 0, "bbb");
            tr.encode_update_v1()
        };

        let u12 = Update::merge_updates(vec![decode_update(&binary1), decode_update(&binary2)]);
        let u12_copy =
            Update::merge_updates(vec![decode_update(&binary1), decode_update(&binary2)]);

        assert_eq!(2, u12.blocks.clients.keys().len());

        let merged_update = Update::merge_updates(vec![u12]);
        assert_eq!(merged_update, u12_copy);
    }

    #[test]
    fn test_v2_encoding_of_fragmented_delete_set() {
        let before = vec![
            0, 1, 0, 11, 129, 215, 239, 201, 16, 198, 237, 152, 220, 8, 4, 4, 0, 4, 1, 1, 0, 11,
            40, 3, 39, 0, 4, 0, 7, 0, 40, 3, 8, 163, 1, 142, 1, 110, 111, 116, 101, 46, 103, 117,
            105, 100, 110, 111, 116, 101, 71, 117, 105, 100, 110, 111, 116, 101, 46, 111, 119, 110,
            101, 114, 111, 119, 110, 101, 114, 110, 111, 116, 101, 46, 116, 121, 112, 101, 110,
            111, 116, 101, 84, 121, 112, 101, 110, 111, 116, 101, 46, 99, 114, 101, 97, 116, 101,
            84, 105, 109, 101, 99, 114, 101, 97, 116, 101, 84, 105, 109, 101, 110, 111, 116, 101,
            46, 116, 105, 116, 108, 101, 116, 105, 116, 108, 101, 49, 112, 114, 111, 115, 101, 109,
            105, 114, 114, 111, 114, 108, 105, 110, 107, 110, 111, 116, 101, 103, 117, 105, 100,
            115, 108, 111, 116, 71, 117, 105, 100, 116, 121, 112, 101, 108, 105, 110, 107, 84, 121,
            112, 101, 99, 104, 105, 108, 100, 114, 101, 110, 98, 9, 8, 10, 5, 9, 8, 15, 74, 0, 5,
            1, 11, 8, 4, 8, 4, 72, 0, 1, 9, 1, 4, 0, 0, 1, 0, 0, 3, 1, 2, 2, 3, 2, 65, 8, 2, 4, 0,
            119, 22, 97, 99, 70, 120, 85, 89, 68, 76, 82, 104, 101, 114, 107, 74, 97, 66, 101, 99,
            115, 99, 51, 103, 125, 136, 57, 125, 0, 119, 13, 49, 54, 56, 53, 53, 51, 48, 50, 56,
            54, 54, 53, 54, 9, 0, 119, 22, 66, 67, 100, 81, 112, 112, 119, 69, 84, 48, 105, 82, 86,
            66, 81, 45, 56, 69, 87, 50, 87, 103, 119, 22, 106, 114, 69, 109, 73, 77, 112, 86, 84,
            101, 45, 99, 114, 78, 50, 86, 76, 51, 99, 97, 72, 81, 119, 8, 108, 105, 110, 107, 110,
            111, 116, 101, 119, 1, 49, 118, 2, 4, 103, 117, 105, 100, 119, 22, 66, 67, 100, 81,
            112, 112, 119, 69, 84, 48, 105, 82, 86, 66, 81, 45, 56, 69, 87, 50, 87, 103, 8, 115,
            108, 111, 116, 71, 117, 105, 100, 119, 22, 106, 114, 69, 109, 73, 77, 112, 86, 84, 101,
            45, 99, 114, 78, 50, 86, 76, 51, 99, 97, 72, 81, 119, 22, 66, 67, 100, 81, 112, 112,
            119, 69, 84, 48, 105, 82, 86, 66, 81, 45, 56, 69, 87, 50, 87, 103, 0,
        ];
        let update = vec![
            0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 198, 182, 140, 174, 4, 1, 2, 0, 0, 5,
        ];
        let doc = Doc::with_options(Options {
            skip_gc: true,
            client_id: ClientID::new(1),
            ..Default::default()
        });
        let prosemirror = doc.get_or_insert_xml_fragment("prosemirror");
        {
            let mut txn = doc.transact_mut();
            let u = Update::decode_v2(&before).unwrap();
            txn.apply_update(u).unwrap();
            let linknote = prosemirror.get(&txn, 0);
            let actual = linknote.and_then(|xml| match xml {
                XmlOut::Element(elem) => Some(elem.tag().clone()),
                _ => None,
            });
            assert_eq!(actual, Some("linknote".into()));
        }
        {
            let mut txn = doc.transact_mut();
            let u = Update::decode_v2(&update).unwrap();
            txn.apply_update(u).unwrap();

            // this should not panic
            let binary = txn.encode_update_v2();
            let _ = Update::decode_v2(&binary).unwrap();

            let linknote = prosemirror.get(&txn, 0);
            assert!(linknote.is_none());
        }
    }

    #[test]
    fn merge_pending_updates() {
        let d0 = Doc::with_client_id(0);
        let server_updates = Arc::new(Mutex::new(vec![]));
        {
            let server_updates = server_updates.clone();
            d0.observe_update_v1("sub", move |_, update| {
                let mut lock = server_updates.lock().unwrap();
                lock.push(update.update.clone());
            })
            .unwrap()
        };
        let txt = d0.get_or_insert_text("textBlock");
        txt.apply_delta(&mut d0.transact_mut(), [Delta::insert("r")]);
        txt.apply_delta(&mut d0.transact_mut(), [Delta::insert("o")]);
        txt.apply_delta(&mut d0.transact_mut(), [Delta::insert("n")]);
        txt.apply_delta(&mut d0.transact_mut(), [Delta::insert("e")]);
        txt.apply_delta(&mut d0.transact_mut(), [Delta::insert("n")]);
        d0.unobserve_update_v1("sub").unwrap();
        drop(d0);

        let updates = Arc::into_inner(server_updates).unwrap();
        let updates = updates.into_inner().unwrap();

        let d1 = Doc::with_client_id(1);
        d1.transact_mut()
            .apply_update(Update::decode_v1(&updates[0]).unwrap())
            .unwrap();
        let u1 = d1
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let d2 = Doc::with_client_id(2);
        d2.transact_mut()
            .apply_update(Update::decode_v1(&u1).unwrap())
            .unwrap();
        d2.transact_mut()
            .apply_update(Update::decode_v1(&updates[1]).unwrap())
            .unwrap();
        let u2 = d2
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let d3 = Doc::with_client_id(3);
        d3.transact_mut()
            .apply_update(Update::decode_v1(&u2).unwrap())
            .unwrap();
        d3.transact_mut()
            .apply_update(Update::decode_v1(&updates[3]).unwrap())
            .unwrap();
        let u3 = d3
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let d4 = Doc::with_client_id(4);
        d4.transact_mut()
            .apply_update(Update::decode_v1(&u3).unwrap())
            .unwrap();
        d4.transact_mut()
            .apply_update(Update::decode_v1(&updates[2]).unwrap())
            .unwrap();
        let u4 = d4
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let d5 = Doc::with_client_id(5);
        d5.transact_mut()
            .apply_update(Update::decode_v1(&u4).unwrap())
            .unwrap();
        d5.transact_mut()
            .apply_update(Update::decode_v1(&updates[4]).unwrap())
            .unwrap();

        let txt5 = d5.get_or_insert_text("textBlock");
        let str = txt5.get_string(&d5.transact());
        assert_eq!(str, "nenor");
    }

    #[test]
    fn apply_update_filling_partial_skip() {
        // ref: https://github.com/y-crdt/yn/issues/3

        // Sequence of updates that, when applied in order, leaves a client with an integrated
        // Skip spanning two clocks and then delivers a single-clock block landing inside it.
        let updates = [
            vec![1, 1, 182, 144, 197, 137, 4, 0, 4, 1, 1, 116, 1, 109, 0],
            vec![
                1, 1, 152, 176, 234, 156, 14, 3, 132, 152, 176, 234, 156, 14, 0, 1, 99, 0,
            ],
            vec![0, 1, 152, 176, 234, 156, 14, 1, 2, 1],
            vec![1, 1, 152, 176, 234, 156, 14, 0, 4, 1, 1, 116, 1, 112, 0],
            vec![
                1, 1, 152, 176, 234, 156, 14, 1, 68, 152, 176, 234, 156, 14, 0, 1, 100, 0,
            ],
            vec![
                1, 1, 152, 176, 234, 156, 14, 2, 196, 152, 176, 234, 156, 14, 1, 152, 176, 234,
                156, 14, 0, 1, 110, 0,
            ],
            vec![
                1, 1, 182, 144, 197, 137, 4, 1, 132, 182, 144, 197, 137, 4, 0, 1, 100, 0,
            ],
        ];

        let doc = Doc::new();
        {
            let mut txn = doc.transact_mut();
            for u in &updates {
                txn.apply_update(Update::decode_v1(u).unwrap()).unwrap();
            }
        }

        let txt = doc.get_or_insert_text("t");
        assert_eq!(txt.get_string(&doc.transact()), "mddpc");
    }

    #[test]
    fn apply_update_filling_middle_of_skip() {
        // Anchor client D builds "PQ".
        let d = Doc::with_client_id(100);
        {
            let txt = d.get_or_insert_text("t");
            let mut txn = d.transact_mut();
            txt.insert(&mut txn, 0, "P");
            txt.insert(&mut txn, 1, "Q");
        }
        let d_state = d
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        // Client C syncs from D, then performs 4 single-block inserts. The anchoring is chosen so
        // that:
        //   - C:3 anchors only to remote blocks (left D:1, right none) => it can integrate while
        //     C:1/C:2 are missing, creating a Skip over clocks [1,3).
        //   - C:2 anchors to present blocks outside the Skip (left D:0, right C:0) => when it
        //     arrives after C:3 it lands in the MIDDLE of the Skip (diff_start > 0).
        let c = Doc::with_client_id(1);
        c.transact_mut()
            .apply_update(Update::decode_v1(&d_state).unwrap())
            .unwrap();
        let updates = Arc::new(Mutex::new(vec![]));
        {
            let updates = updates.clone();
            c.observe_update_v1("sub", move |_, e| {
                updates.lock().unwrap().push(e.update.clone())
            })
            .unwrap()
        };
        let txt = c.get_or_insert_text("t");
        txt.insert(&mut c.transact_mut(), 1, "a"); // C:0  "PaQ"    left D:0, right D:1
        txt.insert(&mut c.transact_mut(), 2, "b"); // C:1  "PabQ"   left C:0, right D:1
        txt.insert(&mut c.transact_mut(), 1, "c"); // C:2  "PcabQ"  left D:0, right C:0
        txt.insert(&mut c.transact_mut(), 5, "d"); // C:3  "PcabQd" left D:1, right none
        c.unobserve_update_v1("sub").unwrap();

        let mut msgs = vec![d_state];
        msgs.extend(updates.lock().unwrap().iter().cloned());
        // msgs: [D state, C:0, C:1, C:2, C:3]

        let apply = |order: &[usize]| -> String {
            let doc = Doc::new();
            {
                let mut txn = doc.transact_mut();
                for &i in order {
                    txn.apply_update(Update::decode_v1(&msgs[i]).unwrap())
                        .unwrap();
                }
            }
            let txt = doc.get_or_insert_text("t");
            
            txt.get_string(&doc.transact())
        };

        // ground truth: full causal delivery order
        let causal = apply(&[0, 1, 2, 3, 4]);
        assert_eq!(causal, "PcabQd");

        // skip-inducing order: D, C:0, then C:3 (creates Skip[1,3)), then C:2 (fills the middle),
        // then C:1. Must converge to the same document state.
        let skipped = apply(&[0, 1, 4, 3, 2]);
        assert_eq!(
            skipped, causal,
            "filling the middle of a Skip dropped a block"
        );
    }

    #[test]
    fn apply_update_pending_delete_set_not_lost() {
        fn apply_updates(updates: &[&[u8]]) -> String {
            let opts = Options {
                skip_gc: true,
                ..Default::default()
            };
            let doc = Doc::with_options(opts);
            {
                let mut txn = doc.transact_mut();
                for u in updates {
                    txn.apply_update(Update::decode_v1(u).unwrap()).unwrap();
                }
            }
            let txn = doc.transact();
            let t = txn.get_text("t").unwrap();
            t.get_string(&txn)
        }

        let a = vec![1, 1, 174, 156, 239, 251, 3, 0, 4, 1, 1, 116, 1, 124, 0]; // insert "|" at 0,
        let b = vec![
            1, 1, 174, 156, 239, 251, 3, 1, 68, 174, 156, 239, 251, 3, 0, 1, 71, 0,
        ]; // insert "G" at 1 (origin A)
        let d = vec![0, 1, 174, 156, 239, 251, 3, 1, 1, 1]; // delete  1 (G)
        let e = vec![0, 1, 174, 156, 239, 251, 3, 1, 0, 1]; // delete 0 (|)

        let causal = apply_updates(&[&a, &b, &d, &e]);
        assert_eq!(causal, "");

        // orderings where the dependency (A) arrives last used to resurrect "G"
        assert_eq!(apply_updates(&[&b, &d, &e, &a]), "");
        assert_eq!(apply_updates(&[&d, &b, &e, &a]), "");
    }

    fn inserts(txn: &TransactionMut) -> Vec<(u32, u32)> {
        let range = txn.insert_set().get(&ClientID::new(1)).unwrap();
        range.ranges().map(|r| (r.start, r.len() as u32)).collect()
    }

    #[test]
    fn issue_763() {
        // ref: https://github.com/y-crdt/y-crdt/issues/763
        // client 1, clock 102: one deleted item, integrated behind a Skip of 0..102
        let ahead = [1, 1, 1, 102, 1, 1, 2, b'f', 1, 1, 1, 1, 1, 1, 63];
        // client 1, clock 70: 196 deleted clocks around the one above
        let around = [1, 1, 1, 70, 1, 1, 2, b'f', 1, 0xc4, 1, 1, 1, 0];
        let doc = Doc::with_client_id(1);
        let mut txn = doc.transact_mut();
        txn.apply_update(Update::decode_v1(&ahead).unwrap())
            .unwrap();
        txn.apply_update(Update::decode_v1(&around).unwrap())
            .unwrap();
        assert!(txn.store().pending.is_none());
        assert_eq!(inserts(&txn), [(70, 196)]);
    }

    #[test]
    fn apply_update_around_known_content() {
        /// Encodes dependency-free GC structs of client 1, with Skips in between.
        fn gc_update(ranges: &[(u32, u32)]) -> Vec<u8> {
            use crate::encoding::write::Write;
            use crate::updates::encoder::{Encoder, EncoderV1};
            let mut blocks = Vec::new();
            let mut clock = ranges[0].0;
            for &(start, len) in ranges {
                if start > clock {
                    blocks.push((BLOCK_SKIP_REF_NUMBER, start - clock));
                }
                blocks.push((BLOCK_GC_REF_NUMBER, len));
                clock = start + len;
            }
            let mut enc = EncoderV1::new();
            enc.write_var(1u32); // number of clients
            enc.write_var(blocks.len() as u32);
            enc.write_client(ClientID::new(1));
            enc.write_var(ranges[0].0);
            for (info, len) in blocks {
                enc.write_info(info);
                enc.write_len(len);
            }
            enc.write_var(0u32); // empty delete set
            enc.to_vec()
        }

        fn check(updates: &[&[(u32, u32)]], expected: &[(u32, u32)]) {
            let doc = Doc::with_client_id(2);
            let mut txn = doc.transact_mut();
            for ranges in updates {
                let update = Update::decode_v1(&gc_update(ranges)).unwrap();
                txn.apply_update(update).unwrap();
            }
            assert!(txn.store().pending.is_none(), "pending after {:?}", updates);
            assert_eq!(inserts(&txn), expected, "after {:?}", updates);
        }

        // the reported case: the known range lies inside the only block of the update
        check(&[&[(102, 1)], &[(70, 196)]], &[(70, 196)]);
        // several known ranges inside the same block
        check(&[&[(102, 1)], &[(150, 10)], &[(70, 196)]], &[(70, 196)]);
        // known ranges that exceed the update on both ends
        check(&[&[(60, 20)], &[(250, 30)], &[(70, 196)]], &[(60, 220)]);
        // updates that consist of several blocks
        check(
            &[&[(80, 5), (100, 5)], &[(70, 20), (95, 30)]],
            &[(70, 20), (95, 30)],
        );
    }

    #[test]
    fn update_state_vector_with_skips() {
        let mut update = Update::new();
        // skip followed by item => not included in state vector as it's not continuous from 0
        update.blocks.add_block(WireBlock::Skip(BlockRange::new(
            ID::new(ClientID::new(1), 0),
            1,
        )));
        update.blocks.add_block(test_item(ClientID::new(1), 1, 1));
        // item starting from non-0 => not included
        update.blocks.add_block(test_item(ClientID::new(2), 1, 1));
        // item => skip => item : second item not included
        update.blocks.add_block(test_item(ClientID::new(3), 0, 1));
        update.blocks.add_block(WireBlock::Skip(BlockRange::new(
            ID::new(ClientID::new(3), 1),
            1,
        )));
        update.blocks.add_block(test_item(ClientID::new(3), 2, 1));

        let sv = update.state_vector();
        assert_eq!(sv, StateVector::from_iter([(ClientID::new(3), 1)]));
    }

    #[test]
    fn test_extends() {
        let mut u = Update::new();
        u.blocks.add_block(test_item(ClientID::new(1), 0, 2)); // new data with partial duplicate
        assert!(u.extends(&StateVector::from_iter([(ClientID::new(1), 1)])));

        let mut u = Update::new();
        u.blocks.add_block(test_item(ClientID::new(1), 0, 1)); // duplicate
        assert!(!u.extends(&StateVector::from_iter([(ClientID::new(1), 1)])));

        let mut u = Update::new();
        u.blocks.add_block(WireBlock::Skip(BlockRange::new(
            ID::new(ClientID::new(1), 0),
            2,
        )));
        u.blocks.add_block(test_item(ClientID::new(1), 2, 1)); // skip cause disjoin in updates
        assert!(!u.extends(&StateVector::from_iter([(ClientID::new(1), 1)])));

        let mut u = Update::new();
        u.blocks.add_block(test_item(ClientID::new(1), 1, 1)); // adjacent
        assert!(u.extends(&StateVector::from_iter([(ClientID::new(1), 1)])));

        let mut u = Update::new();
        u.blocks.add_block(test_item(ClientID::new(1), 2, 1)); // disjoint
        assert!(!u.extends(&StateVector::from_iter([(ClientID::new(1), 1)])));
    }

    #[test]
    fn empty_update_v1() {
        let u = Update::new();
        let binary = u.encode_v1();
        assert_eq!(&binary, Update::EMPTY_V1)
    }

    #[test]
    fn empty_update_v2() {
        let u = Update::new();
        let binary = u.encode_v2();
        assert_eq!(&binary, Update::EMPTY_V2)
    }

    #[test]
    fn update_v2_with_skips() {
        let u1 = update_with_skips();
        let encoded = u1.encode_v2();
        let u2 = Update::decode_v2(&encoded).unwrap();
        assert_eq!(u1, u2);
    }

    #[test]
    fn skip_block_v2_roundtrip() {
        use crate::updates::decoder::{DecodeLimits, DecoderV2};
        use crate::updates::encoder::{Encoder, EncoderV2};

        let id = ID::new(ClientID::new(1), 5);
        let skip = WireBlock::Skip(BlockRange::new(id, 3));
        let mut encoder = EncoderV2::new();
        skip.encode_with_offset(&mut encoder, 0);
        let bytes = encoder.to_vec();
        let mut decoder = DecoderV2::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(
            Update::decode_block(id, &mut decoder, &DecodeLimits::default()).unwrap(),
            Some(skip)
        );
    }

    #[test]
    fn pending_update_check() {
        let update = update_with_skips();
        let expected = update.encode_v1();
        let doc = Doc::with_client_id(2);
        let mut txn = doc.transact_mut();
        let txt = txn.get_or_insert_text("test");
        txn.apply_update(update).unwrap();
        let str = txt.get_string(&txn);
        assert_eq!(str, "hello"); // 'world' is missing because of skip block
        assert!(txn.has_missing_updates());
        let state = txn.encode_state_as_update_v1(&Default::default());
        assert_eq!(state, expected); // we include pending update
        let pending = txn.prune_pending();
        assert!(pending.is_some());
        let state = txn.encode_state_as_update_v1(&Default::default());
        assert_ne!(state, expected); // we pruned pending update
        let joined = merge_updates_v1([state, pending.unwrap().encode_v1()]).unwrap();
        assert_eq!(joined, expected); // we joined current and pending state, they should be equal
    }

    fn update_with_skips() -> Update {
        Update {
            blocks: BlockSet {
                clients: HashMap::from_iter([(
                    ClientID::new(1),
                    VecDeque::from_iter([
                        WireBlock::Item(
                            WireItem::new(
                                ID::new(ClientID::new(1), 0),
                                None,
                                None,
                                WireParent::Named("test".into()),
                                None,
                                WireContent::String("hello".into()),
                            )
                            .unwrap(),
                        ),
                        WireBlock::Skip(BlockRange::new(ID::new(ClientID::new(1), 5), 3)),
                        WireBlock::Item(
                            WireItem::new(
                                ID::new(ClientID::new(1), 8),
                                Some(ID::new(ClientID::new(1), 7)),
                                None,
                                WireParent::Unknown,
                                None,
                                WireContent::String("world".into()),
                            )
                            .unwrap(),
                        ),
                    ]),
                )]),
            },
            delete_set: IdSet::default(),
        }
    }

    fn test_item(client_id: ClientID, clock: u32, len: u32) -> WireBlock {
        assert!(len > 0);
        let any: Vec<_> = (0..len).map(Any::from).collect();
        WireBlock::Item(
            WireItem::new(
                ID::new(client_id, clock),
                None,
                None,
                WireParent::Named("test".into()),
                None,
                WireContent::Any(any),
            )
            .unwrap(),
        )
    }

    fn decode_update(bin: &[u8]) -> Update {
        Update::decode(&mut DecoderV1::new(Cursor::new(bin))).unwrap()
    }

    mod malformed_input {
        use crate::block::{BLOCK_GC_REF_NUMBER, BLOCK_SKIP_REF_NUMBER};
        use crate::encoding::read::{Error, MalformedKind};
        use crate::updates::decoder::Decode;
        use crate::{Doc, GetString, ReadTxn, StateVector, Text, Transact, Update};

        const TEXT: &str = "hello world, this is a yrs document";

        fn valid_update() -> Vec<u8> {
            let doc = Doc::new();
            let text = doc.get_or_insert_text("t");
            text.push(&mut doc.transact_mut(), TEXT);
            
            {
                let txn = doc.transact();
                txn.encode_state_as_update_v1(&StateVector::default())
            }
        }

        fn decode_and_apply(bytes: &[u8]) {
            if let Ok(update) = Update::decode_v1(bytes) {
                let doc = Doc::new();
                let _ = doc.transact_mut().apply_update(update);
            }
        }

        #[test]
        fn invalid_utf8_in_string_content_returns_error() {
            let mut bytes = valid_update();
            let offset = bytes
                .windows(TEXT.len())
                .position(|window| window == TEXT.as_bytes())
                .expect("text content must be encoded in the update");
            bytes[offset] = 0xff;
            assert!(Update::decode_v1(&bytes).is_err());
        }

        /// A corrupted update must not abort the process.
        #[test]
        fn no_single_byte_corruption_aborts() {
            let good = valid_update();
            for i in 0..good.len() {
                for xor in [0x01u8, 0x7f, 0xff] {
                    let mut bad = good.clone();
                    bad[i] ^= xor;
                    let _ = std::panic::catch_unwind(|| decode_and_apply(&bad));
                }
            }
        }
        #[test]
        fn empty_client_listing() {
            let doc = Doc::with_client_id(5);
            let text = doc.get_or_insert_text("text");
            text.insert(&mut doc.transact_mut(), 0, "a");
            // client 5 with no blocks, then with only a zero-length string item
            let no_blocks = [1, 0, 5, 0, 0];
            let zero_len = [1, 1, 5, 0, 0x04, 1, 4, b't', b'e', b'x', b't', 0, 0];
            for bin in [&no_blocks[..], &zero_len[..]] {
                let update = Update::decode_v1(bin).unwrap();
                doc.transact_mut().apply_update(update).unwrap();
            }
            assert_eq!(text.get_string(&doc.transact()), "a");
        }

        #[test]
        fn zero_length_gc_block_is_rejected() {
            let bytes = [1, 1, 96, 0, BLOCK_GC_REF_NUMBER, 0, 0];
            assert!(matches!(
                Update::decode_v1(&bytes),
                Err(Error::Malformed(MalformedKind::EmptyBlock))
            ));
        }

        #[test]
        fn zero_length_skip_block_is_rejected() {
            let bytes = [1, 1, 96, 0, BLOCK_SKIP_REF_NUMBER, 0, 0];
            assert!(matches!(
                Update::decode_v1(&bytes),
                Err(Error::Malformed(MalformedKind::EmptyBlock))
            ));
        }
    }
}
