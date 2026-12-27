use crate::block::{Block, BlockRange, BlockRef, ClientID, ItemPtr, ID};
use crate::slice::ItemSlice;
use crate::types::TypePtr;
use crate::update::BlockSet;
use crate::utils::client_hasher::ClientHasher;
use crate::*;
use std::cell::UnsafeCell;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::ops::{Index, Range, RangeInclusive};
use std::vec::Vec;

/// A resizable list of blocks inserted by a single client.
#[repr(transparent)]
#[derive(Default)]
pub(crate) struct ClientBlockList {
    inner: Vec<UnsafeCell<Block>>,
}

struct SquashBlockRange {
    range: Range<usize>,
    gc_block: bool,
}

// SAFETY: `ClientBlockList` is exclusively accessed through `Store`, which is guarded by
// `RwLock` (sync transactions). Individual `UnsafeCell<Block>` entries are only mutated under
// the write lock and never shared across threads unsynchronized.
unsafe impl Send for ClientBlockList {}
// SAFETY: See `Send` invariant above; all interior `UnsafeCell<Block>` access is synchronized by `Store`.
unsafe impl Sync for ClientBlockList {}

impl ClientBlockList {
    pub fn last(&self) -> Option<BlockRef<'_>> {
        let cell = self.inner.last()?;
        Some(BlockRef::new(cell))
    }

    pub fn clock(&self) -> u32 {
        match self.last() {
            None => 0,
            Some(block) => block.as_ref().next_clock(),
        }
    }

    pub(crate) fn get(&self, index: usize) -> Option<BlockRef<'_>> {
        let cell = self.inner.get(index)?;
        Some(BlockRef::new(cell))
    }

    /// Given a block's identifier clock value, return an offset under which this block could be
    /// found using binary search algorithm, or a index under which this block should be inserted.
    pub(crate) fn find_index(&self, clock: u32) -> Option<usize> {
        if self.inner.is_empty() {
            return None;
        }
        let last_idx = self.inner.len() - 1;
        // SAFETY: `last_idx < self.inner.len()` and `Store` holds a transaction lock preventing concurrent mutation.
        let (last_start, last_end) = unsafe { &*self.inner[last_idx].get() }.clock_range();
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
            // SAFETY: `mid < last_idx < self.inner.len()` and `Store` holds a transaction lock preventing concurrent mutation.
            let (start, end) = unsafe { &*self.inner[mid].get() }.clock_range();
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

    /// Attempts to find a Block which contains given clock sequence number within current block
    /// list. Clocks are considered to work in left-side inclusive way, meaning that block with
    /// an ID (<client-id>, 0) and length 2, with contain all elements with clock values
    /// corresponding to {0,1} but not 2.
    fn get_block(&self, clock: u32) -> Option<BlockRef<'_>> {
        let idx = self.find_index(clock)?;
        self.get(idx)
    }

    pub(crate) fn insert(&mut self, index: usize, cell: Block) {
        self.inner.insert(index, UnsafeCell::new(cell));
    }

    /// Pushes a new block at the end of this block list.
    fn push(&mut self, cell: Block) {
        self.inner.push(UnsafeCell::new(cell));
    }

    /// Returns a number of blocks stored within this list.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn iter(&self) -> ClientBlockListIter<'_> {
        ClientBlockListIter(self.inner.iter())
    }

    /// Attempts to squash multiple blocks within the given range of indices.
    /// For each block in the `indices_range`, it will check if the block can be squashed with its left neighbor.
    /// If consecutive blocks are squashable, they are tracked in a range and processed in bulk to compact
    /// the list efficiently. The function supports both GC and Block cells.
    ///
    /// - For GC blocks: If blocks are consecutive, the range is extended and squashing is deferred until
    ///   all squashable blocks are identified.
    ///
    /// - For Block cells: The function attempts to squash the contents of the right block into the left block.
    ///   If successful, it tracks the blocks to be removed and rewires references in the parent node if necessary.
    ///   Block cells currently don't support range compaction due to the complexity of squashing Blocks.
    ///
    /// The function processes all blocks in reverse order (from the end of the range to the start),
    /// compacts the list by removing squashed blocks, and updates references for any parent-child relationships
    /// affected by the squashing.
    ///
    /// # Arguments
    /// * `indices_range` - A range of indices, where each index represents a block in the list to be examined
    ///   for squashing. The range must be non-empty (`start` must be <= `end`).
    ///
    /// # Panics
    /// * Panics if `indices_range.start()` is greater than `indices_range.end()`.
    ///
    /// Commits use [Self::squash_deleted_ranges], which does the same for every deleted range of
    /// a transaction and removes the squashed blocks once. This one is kept for tests, which
    /// compare the two.
    #[cfg(test)]
    pub(crate) fn squash_left_range_compaction(&mut self, indices_range: RangeInclusive<usize>) {
        assert!(indices_range.start() <= indices_range.end());
        if self.inner.len() < 2 || *indices_range.end() == 0 {
            return;
        }
        let start = (*indices_range.start()).max(1);
        let end = (*indices_range.end()).min(self.inner.len() - 1);
        if start > end {
            return;
        }
        let mut squash_intervals: Vec<SquashBlockRange> = Vec::new();

        for right_index in (start..=end).rev() {
            let (l, r) = self.inner.split_at_mut(right_index);
            let left = l[l.len() - 1].get_mut();
            let right = r[0].get_mut();

            match (left, right) {
                (Block::GC(left_gc), Block::GC(right_gc)) => {
                    // Only merge adjacent GC ranges whose combined length fits in u32.
                    if left_gc.clock.checked_add(left_gc.len) != Some(right_gc.clock) {
                        continue;
                    }
                    let mut extended = false;
                    match squash_intervals.last_mut() {
                        Some(last_range) if last_range.gc_block
                            && last_range.range.start - 1 == right_index => {
                                let end_gc = match r[last_range.range.end - right_index].get_mut() {
                                    Block::GC(gc) => *gc,
                                    _ => unreachable!(),
                                };
                                let span = end_gc
                                    .clock
                                    .checked_sub(left_gc.clock)
                                    .and_then(|d| d.checked_add(end_gc.len));
                                if span.is_some() {
                                    last_range.range.start = right_index;
                                    extended = true;
                                }
                            }
                        _ => {}
                    }

                    if !extended {
                        // Add new range if no consecutive block found
                        squash_intervals.push(SquashBlockRange {
                            range: Range {
                                start: right_index,
                                end: right_index,
                            },
                            gc_block: true,
                        });
                    }
                }
                (Block::Item(left), Block::Item(right)) => {
                    let mut left = ItemPtr::from(left);
                    let right = ItemPtr::from(right);
                    if left.try_squash(right) {
                        // Merge right into left Blocks one by one.
                        squash_intervals.push(SquashBlockRange {
                            range: Range {
                                start: right_index,
                                end: right_index,
                            },
                            gc_block: false,
                        });
                    }
                }
                _ => { /* cannot squash incompatible types */ }
            }
        }

        for squash_range in &squash_intervals {
            let start_idx = squash_range.range.start;
            let end_idx = squash_range.range.end;
            assert!(start_idx <= end_idx);

            let (left_slice, right_slice) = self.inner.split_at_mut(end_idx);

            // The start_idx - 1 element is the one want to squash into.
            let left = left_slice[start_idx - 1].get_mut();
            let right = &*right_slice[0].get_mut();

            match (left, right) {
                (Block::GC(left), Block::GC(right)) => {
                    if let Some(new_len) = right
                        .clock
                        .checked_sub(left.clock)
                        .and_then(|d| d.checked_add(right.len))
                    {
                        left.len = new_len;
                    } else {
                        continue;
                    }
                }
                (Block::Item(left), Block::Item(right)) => {
                    let left = ItemPtr::from(left);
                    let right = ItemPtr::from(right.as_ref());
                    if let Some(key) = right.parent_sub.as_deref()
                        && let TypePtr::Branch(mut parent) = right.parent
                            && let Some(e) = parent.map.get_mut(key)
                                && right == *e {
                                    *e = left;
                                }
                }
                _ => { /* cannot squash incompatible types */ }
            }

            // Finally, remove the BlockCells in bulk.
            self.inner.drain(start_idx..=end_idx);
        }
    }

    /// Squashes the blocks around each of a transaction's deleted clock `ranges` of this client
    /// into their left neighbours, and removes the squashed blocks from the list in one pass at
    /// the end.
    ///
    /// For each range it squashes exactly what `squash_left_range_compaction` squashes when
    /// called once per range, from the last range to the first, with the indices computed after
    /// the previous range's blocks were removed. That removal shifts the rest of the list, so
    /// doing it per range costs the number of ranges times the length of the list; here each
    /// range only marks the blocks it squashed, and they are removed together.
    ///
    /// A squashed block stays in the list until the end, after the block it was squashed into,
    /// whose clock range then covers it. Every block squashed so far starts after the end of the
    /// range being processed. So the block that holds the range's last clock is never one of
    /// them, the first block after it that is not is the one that holds its next clock, and the
    /// walk to the left from there meets none of them: the range sees the same blocks, in the
    /// same order, as the per-range code sees.
    ///
    /// `ranges` must be sorted and disjoint, as the ranges of an `IdRange` are, and are given
    /// from the last to the first.
    pub(crate) fn squash_deleted_ranges<I>(&mut self, ranges: I)
    where
        I: Iterator<Item = Range<u32>>,
    {
        if self.inner.len() < 2 {
            return;
        }
        let mut removed: Vec<RangeInclusive<usize>> = Vec::new();
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut squash_intervals: Vec<(usize, SquashBlockRange)> = Vec::new();
        for r in ranges {
            if r.start >= r.end {
                continue;
            }
            // Start with merging the block next to the last deleted one: the block holding the
            // range's last clock, and the next one not squashed into it, or itself when there is
            // none.
            let last = self.find_index(r.end - 1).unwrap_or_default();
            let next = self[last]
                .clock_start()
                .checked_add(self[last].len())
                .and_then(|c| self.find_index(c))
                .unwrap_or(last);

            // Each (left, right) pair to try, from the right, while the right one starts in the
            // range.
            pairs.clear();
            let mut si = next;
            while si > 0 && self[si].clock_start() >= r.start {
                let left = if si == next && next > last {
                    last
                } else {
                    si - 1
                };
                pairs.push((left, si));
                si = left;
            }

            // As in `squash_left_range_compaction`: items are squashed now, consecutive GC
            // blocks are gathered into one interval, squashed below. Each interval is kept with
            // the index of the block it is squashed into.
            squash_intervals.clear();
            for &(left_index, right_index) in &pairs {
                if left_index >= right_index {
                    continue;
                }
                let (left_slice, right_slice) = self.inner.split_at_mut(right_index);
                let left = left_slice[left_index].get_mut();
                let right = right_slice[0].get_mut();
                match (left, right) {
                    (Block::GC(left_gc), Block::GC(right_gc)) => {
                        // Only merge adjacent GC ranges whose combined length fits in u32.
                        if left_gc.clock.checked_add(left_gc.len) != Some(right_gc.clock) {
                            continue;
                        }
                        let mut extended = false;
                        if let Some((into, last_range)) = squash_intervals.last_mut()
                            && last_range.gc_block
                            && *into == right_index
                        {
                            let end_gc =
                                match right_slice[last_range.range.end - right_index].get_mut() {
                                    Block::GC(gc) => *gc,
                                    _ => unreachable!(),
                                };
                            let span = end_gc
                                .clock
                                .checked_sub(left_gc.clock)
                                .and_then(|d| d.checked_add(end_gc.len));
                            if span.is_some() {
                                last_range.range.start = right_index;
                                *into = left_index;
                                extended = true;
                            }
                        }
                        if !extended {
                            squash_intervals.push((
                                left_index,
                                SquashBlockRange {
                                    range: right_index..right_index,
                                    gc_block: true,
                                },
                            ));
                        }
                    }
                    (Block::Item(left), Block::Item(right)) => {
                        let mut left = ItemPtr::from(left);
                        let right = ItemPtr::from(right);
                        if left.try_squash(right) {
                            squash_intervals.push((
                                left_index,
                                SquashBlockRange {
                                    range: right_index..right_index,
                                    gc_block: false,
                                },
                            ));
                        }
                    }
                    _ => { /* cannot squash incompatible types */ }
                }
            }

            for (into, squash_range) in &squash_intervals {
                let start_idx = squash_range.range.start;
                let end_idx = squash_range.range.end;
                debug_assert!(*into < start_idx && start_idx <= end_idx);

                let (left_slice, right_slice) = self.inner.split_at_mut(end_idx);
                let left = left_slice[*into].get_mut();
                let right = &*right_slice[0].get_mut();
                match (left, right) {
                    (Block::GC(left), Block::GC(right)) => {
                        if let Some(new_len) = right
                            .clock
                            .checked_sub(left.clock)
                            .and_then(|d| d.checked_add(right.len))
                        {
                            left.len = new_len;
                        } else {
                            continue;
                        }
                    }
                    (Block::Item(left), Block::Item(right)) => {
                        let left = ItemPtr::from(left);
                        let right = ItemPtr::from(right.as_ref());
                        if let Some(key) = right.parent_sub.as_deref()
                            && let TypePtr::Branch(mut parent) = right.parent
                            && let Some(e) = parent.map.get_mut(key)
                            && right == *e
                        {
                            *e = left;
                        }
                    }
                    _ => { /* cannot squash incompatible types */ }
                }
                removed.push(start_idx..=end_idx);
            }
        }
        self.remove_all(removed);
    }

    /// Removes the blocks at the given index ranges, which may overlap, in one pass over the
    /// list from the first of them.
    fn remove_all(&mut self, mut removed: Vec<RangeInclusive<usize>>) {
        if removed.is_empty() {
            return;
        }
        removed.sort_unstable_by_key(|r| *r.start());
        let first = *removed[0].start();
        let mut write = first;
        let mut ranges = removed.iter().peekable();
        let mut removed_to: Option<usize> = None;
        for read in first..self.inner.len() {
            while let Some(r) = ranges.next_if(|r| *r.start() <= read) {
                removed_to = removed_to.max(Some(*r.end()));
            }
            if removed_to.is_none_or(|end| read > end) {
                self.inner.swap(write, read);
                write += 1;
            }
        }
        self.inner.truncate(write);
    }

    /// Attempts to squash block at a given `index` with a corresponding block on its left side.
    /// If this succeeds, block under a given `index` will be removed, and its contents will be
    /// squashed into its left neighbor. In such case a squash result will be returned in order to
    /// later on rewire left/right neighbor changes that may have occurred as a result of squashing
    /// and block removal.
    pub(crate) fn squash_left(&mut self, pos: usize) -> usize {
        let mut i = pos;
        while i > 0 {
            let (left_slice, right_slice) = self.inner.split_at_mut(i);
            let left = left_slice[i - 1].get_mut();
            let right = right_slice[0].get_mut();
            if left.is_deleted() == right.is_deleted()
                && left.same_type(right)
                && left.try_squash(right)
            {
                // update parent's map entry if necessary
                if let Block::Item(right) = right
                    && let Some(parent_sub) = &right.parent_sub
                        && let Some(mut parent) = right.parent.as_branch().copied()
                            && let Some(e) = parent.map.get_mut(parent_sub)
                                && **e == **right {
                                    *e = left.as_item().unwrap(); // already confirmed they're the same_type
                                }
            } else {
                break;
            }

            i -= 1;
        }

        let merged = pos - i;
        if merged > 0 {
            self.inner.drain(i + 1..=pos);
        }
        merged
    }
}

impl Index<usize> for ClientBlockList {
    type Output = Block;

    fn index(&self, index: usize) -> &Self::Output {
        // SAFETY: Indexing borrows `&self` under an active transaction lock on `Store`;
        // bounds are checked by `self.inner[index]`.
        unsafe { &*self.inner[index].get() }
    }
}

pub(crate) struct ClientBlockListIter<'a>(std::slice::Iter<'a, UnsafeCell<Block>>);

impl<'a> Iterator for ClientBlockListIter<'a> {
    type Item = BlockRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let cell = self.0.next()?;
        Some(BlockRef::new(cell))
    }
}

/// Block store is a collection of all blocks known to a document owning instance of this type.
/// Blocks are organized per client ID and contain a resizable list of all blocks inserted by that
/// client.
pub(crate) struct BlockStore {
    clients: HashMap<ClientID, ClientBlockList, BuildHasherDefault<ClientHasher>>,
    pub(crate) skips: IdSet,
    pub(crate) offset_kind: OffsetKind,
}

impl Default for BlockStore {
    fn default() -> Self {
        BlockStore {
            clients: HashMap::default(),
            skips: IdSet::default(),
            offset_kind: OffsetKind::Bytes,
        }
    }
}

pub(crate) type Iter<'a> = std::collections::hash_map::Iter<'a, ClientID, ClientBlockList>;
pub(crate) type IterMut<'a> = std::collections::hash_map::IterMut<'a, ClientID, ClientBlockList>;

impl BlockStore {
    /// Checks if block store is empty. Empty block store doesn't contain any blocks, neither active
    /// nor tombstoned.
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    pub fn is_missing(&self, id: &ID) -> bool {
        id.clock >= self.get_clock(&id.client) || self.skips.contains(id)
    }

    #[allow(dead_code)]
    pub fn contains(&self, id: &ID) -> bool {
        if let Some(clients) = self.clients.get(&id.client) {
            id.clock < clients.clock()
        } else {
            false
        }
    }

    pub(crate) fn is_covered_by_skip(&self, id: &ID, block_end: u32) -> bool {
        match self.get_block(id) {
            Some(block) => matches!(
                block.as_ref(),
                Block::Skip(skip)
                    if id.clock >= skip.clock
                        && skip.clock.checked_add(skip.len).is_some_and(|end| block_end <= end)
            ),
            None => false,
        }
    }

    pub fn push(&mut self, block: Block) {
        let id = block.id();
        match self.clients.entry(id.client) {
            Entry::Occupied(mut e) => {
                let list = e.get_mut();
                match list.last() {
                    Some(last) if last.as_ref().next_clock() != block.clock_start() => {
                        // This path is only valid when replacing a covering Skip block;
                        // never overwrite a live linked Item or GC block.
                        let clock_start = block.clock_start();
                        let block_end = block
                            .clock_start()
                            .checked_add(block.len())
                            .expect("BlockStore::push block clock range overflow");
                        let mut index = list
                            .find_index(clock_start)
                            .expect("BlockStore::push target clock not found");
                        // SAFETY: `self` is borrowed exclusively (`&mut self`) and `index` came from `find_index`.
                        let skip_range = match unsafe { &*list.inner[index].get() } {
                            Block::Skip(skip) => *skip,
                            other => panic!(
                                "BlockStore::push attempted to overwrite non-Skip block {:?} with {:?}",
                                other.range(),
                                block.range()
                            ),
                        };
                        let skip_end = skip_range
                            .clock
                            .checked_add(skip_range.len)
                            .expect("BlockStore::push skip range overflow");
                        assert!(
                            clock_start >= skip_range.clock && block_end <= skip_end,
                            "BlockStore::push block {:?} is not covered by Skip {:?}",
                            block.range(),
                            skip_range
                        );
                        let diff_start = clock_start - skip_range.clock;
                        let diff_end = skip_end - block_end;
                        if diff_start > 0 {
                            list.insert(
                                index,
                                Block::Skip(BlockRange::new(skip_range.id(), diff_start)),
                            );
                            index += 1;
                        }
                        if diff_end > 0 {
                            let next_id = ID::new(block.id().client, block_end);
                            let skip = Block::Skip(BlockRange::new(next_id, diff_end));
                            list.inner.insert(index + 1, UnsafeCell::new(skip));
                        }
                        self.skips.remove_range(&block.range());
                        list.inner[index] = UnsafeCell::new(block);
                    }
                    _ => list.inner.push(UnsafeCell::new(block)),
                }
            }
            Entry::Vacant(e) => {
                let list = e.insert(ClientBlockList::default());
                list.push(block);
            }
        }
    }

    /// Returns an iterator over the client and block lists pairs known to a current block store.
    pub fn iter(&self) -> Iter<'_> {
        self.clients.iter()
    }

    /// Returns an iterator over the client and mutable block lists pairs known to a current block store.
    pub fn iter_mut(&mut self) -> IterMut<'_> {
        self.clients.iter_mut()
    }

    /// Returns a state vector, which is a compact representation of the state of blocks integrated
    /// into a current block store. This state vector can later be encoded and send to a remote
    /// peers in order to calculate differences between two stored and produce a compact update,
    /// that can be applied in order to fill missing update information.
    pub fn get_state_vector(&self) -> StateVector {
        let mut map: HashMap<ClientID, u32, _> = self
            .clients
            .iter()
            .map(|(client_id, list)| (*client_id, list.clock()))
            .collect();

        for (client, ranges) in self.skips.iter() {
            if let Some(clock) = ranges.clock_start() {
                map.insert(*client, clock);
            }
        }

        StateVector::new(map)
    }

    pub(crate) fn known_state(&self, ss: &BlockSet) -> IdSet {
        let mut known_state = IdSet::default();
        for client in ss.clients.keys() {
            if let Some(store_structs) = self.clients.get(client) {
                let last = store_structs.last().unwrap().as_ref();
                known_state.insert(ID::new(*client, 0), last.next_clock());
                // remove known items from ss
                if let Some(skips) = self.skips.get(client) {
                    for (skip, _) in skips.iter() {
                        known_state.remove_range(&BlockRange::new(
                            ID::new(*client, skip.start),
                            skip.end - skip.start,
                        ));
                    }
                }
            }
        }
        known_state
    }

    pub(crate) fn get_client(&self, client_id: &ClientID) -> Option<&ClientBlockList> {
        self.clients.get(client_id)
    }

    pub(crate) fn get_client_mut(&mut self, client_id: &ClientID) -> Option<&mut ClientBlockList> {
        self.clients.get_mut(client_id)
    }

    /// Returns immutable reference to a block, given its pointer. Returns `None` if not such
    /// block could be found.
    pub(crate) fn get_block(&self, id: &ID) -> Option<BlockRef<'_>> {
        let clients = self.clients.get(&id.client)?;
        clients.get_block(id.clock)
    }

    pub(crate) fn get_item(&self, id: &ID) -> Option<ItemPtr> {
        let cell = self.get_block(id)?;
        let item = cell.as_item()?;
        Some(ItemPtr::from(item))
    }

    /// Returns a block slice that represents a range of data within a particular block containing
    /// provided [ID], starting from that [ID] until the end of the block.
    ///
    /// Example: *for a block `A:1..=5` and id `A:3`, the returned slice will represent `A:3..=5`*.
    pub(crate) fn get_item_clean_start(&self, id: &ID) -> Option<ItemSlice> {
        let ptr = self.get_item(id)?;
        let offset = id.clock - ptr.id().clock;
        Some(ItemSlice::new(ptr, offset, ptr.len() - 1))
    }

    /// Returns a block slice that represents a range of data within a particular block containing
    /// provided [ID], starting from the beginning of the block until the that [ID] (inclusive).
    ///
    /// Example: *for a block `A:1..=5` and id `A:3`, the returned slice will represent `A:1..=3`*.
    pub(crate) fn get_item_clean_end(&self, id: &ID) -> Option<ItemSlice> {
        let ptr = self.get_item(id)?;
        let block_id = ptr.id();
        let offset = id.clock - block_id.clock;
        Some(ItemSlice::new(ptr, 0, offset))
    }

    /// Returns the last observed clock sequence number for a given `client`. This is exclusive
    /// value meaning it describes a clock value of the beginning of the next block that's about
    /// to be inserted. You cannot use that clock value to find any existing block content.
    pub fn get_clock(&self, client: &ClientID) -> u32 {
        if let Some(list) = self.clients.get(client) {
            list.clock()
        } else {
            0
        }
    }

    /// Returns a mutable reference to block list for the given `client`. In case when no such list
    /// existed, a new one will be created and returned.
    pub(crate) fn get_client_blocks_mut(&mut self, client: ClientID) -> &mut ClientBlockList {
        self.clients
            .entry(client)
            .or_default()
    }

    /// Given block pointer, tries to split it, returning a true, if block was split in result of
    /// calling this action, and false otherwise.
    pub fn split_block(
        &mut self,
        mut block: ItemPtr,
        offset: u32,
        encoding: OffsetKind,
    ) -> Option<ItemPtr> {
        let id = *block.id();
        let blocks = self.clients.get_mut(&id.client)?;
        let index = blocks.find_index(id.clock)?;
        let mut right = block.splice(offset, encoding, self.offset_kind)?;
        let right_ptr = ItemPtr::from(&mut right);
        blocks.insert(index + 1, right.into());

        Some(right_ptr)
    }

    pub(crate) fn split_block_inner(&mut self, block: ItemPtr, offset: u32) -> Option<ItemPtr> {
        self.split_block(block, offset, OffsetKind::Utf16)
    }
}

impl std::fmt::Debug for ClientBlockList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::fmt::Display for ClientBlockList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.inner.iter()).finish()
    }
}

impl std::fmt::Debug for BlockStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::fmt::Display for BlockStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("");
        for (k, v) in self.clients.iter() {
            s.field(&k.to_string(), v);
        }
        s.finish()
    }
}

#[cfg(test)]
mod test {
    use crate::block::{Block, ClientID, Item, ItemContent, ItemPtr};
    use crate::block_store::BlockStore;
    use crate::types::TypePtr;
    use crate::{Doc, GetString, Text, Transact, Update, ID};

    #[test]
    #[should_panic(expected = "attempted to overwrite non-Skip block")]
    fn block_store_push_refuses_to_overwrite_live_item() {
        let mut store = BlockStore::default();
        let item1 = Item::new(
            ID::new(ClientID::new(1), 0),
            None,
            None,
            None,
            None,
            TypePtr::Named("t".into()),
            None,
            ItemContent::String("a".into()),
        )
        .unwrap();
        let item2 = Item::new(
            ID::new(ClientID::new(1), 1),
            None,
            None,
            None,
            None,
            TypePtr::Named("t".into()),
            None,
            ItemContent::String("b".into()),
        )
        .unwrap();
        let overlap = Item::new(
            ID::new(ClientID::new(1), 0),
            None,
            None,
            None,
            None,
            TypePtr::Named("t".into()),
            None,
            ItemContent::String("c".into()),
        )
        .unwrap();
        store.push(Block::Item(item1));
        store.push(Block::Item(item2));
        // Must panic instead of freeing live item1 at clock 0!
        store.push(Block::Item(overlap));
    }

    #[test]
    fn update_integrate_skips_overlapping_non_skip_blocks_directly() {
        let doc = Doc::with_client_id(1);
        let text = doc.get_or_insert_text("t");
        text.insert(&mut doc.transact_mut(), 0, "hello");

        let mut dup_update = Update::new();
        dup_update.blocks.add_block(crate::update::WireBlock::Item(
            crate::update::WireItem::new(
                ID::new(ClientID::new(1), 0),
                None,
                None,
                crate::update::WireParent::Named("t".into()),
                None,
                crate::update::WireContent::String("xxxxx".into()),
            )
            .unwrap(),
        ));

        {
            let mut txn = doc.transact_mut();
            let (pending, ds, _) = dup_update.integrate(&mut txn).unwrap();
            assert!(pending.is_none());
            assert!(ds.is_none());
        }
        assert_eq!(text.get_string(&doc.transact()), "hello");
    }

    #[test]
    fn item_ptr_try_squash_rejects_mismatched_parent_or_sub() {
        let mut a = Item::new(
            ID::new(ClientID::new(1), 0),
            None,
            None,
            None,
            None,
            TypePtr::Named("p1".into()),
            None,
            ItemContent::String("a".into()),
        )
        .unwrap();
        let mut b = Item::new(
            ID::new(ClientID::new(1), 1),
            None,
            Some(ID::new(ClientID::new(1), 0)),
            None,
            None,
            TypePtr::Named("p2".into()),
            None,
            ItemContent::String("b".into()),
        )
        .unwrap();
        let mut a_ptr = ItemPtr::from(&mut a);
        let b_ptr = ItemPtr::from(&mut b);
        a_ptr.right = Some(b_ptr);
        assert!(!a_ptr.try_squash(b_ptr));

        // Same parent, different parent_sub must also reject.
        b.parent = TypePtr::Named("p1".into());
        b.parent_sub = Some("k".into());
        let b_ptr = ItemPtr::from(&mut b);
        a_ptr.right = Some(b_ptr);
        assert!(!a_ptr.try_squash(b_ptr));
    }
}
