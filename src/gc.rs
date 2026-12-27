use crate::block::{Block, ClientID};
use crate::{IdSet, Store, TransactionMut, ID};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct GCCollector {
    marked: HashMap<ClientID, Vec<u32>>,
}

impl GCCollector {
    /// Garbage collect all blocks deleted within current transaction scope.
    pub fn collect(txn: &mut TransactionMut) {
        let mut gc = Self::default();
        gc.mark_in_scope(&mut txn.store, None, &txn.delete_set);
        gc.collect_marked(txn);
    }

    /// Garbage collect all deleted blocks from current transaction's document store.
    pub fn collect_all(txn: &mut TransactionMut, delete_set: Option<&IdSet>) {
        let mut gc = Self::default();
        match delete_set {
            None => gc.mark_all(txn),
            Some(ds) => gc.mark_in_scope(&mut txn.store, Some(&mut txn.merge_blocks), ds),
        }
        gc.collect_marked(txn);
    }

    /// Mark deleted items based on a provided delete set.
    fn mark_in_scope(
        &mut self,
        store: &mut Store,
        mut merge_blocks: Option<&mut Vec<ID>>,
        delete_set: &IdSet,
    ) {
        for (client, range) in delete_set.iter() {
            if let Some(blocks) = store.blocks.get_client_mut(client) {
                for delete_item in range.iter().rev() {
                    let mut start = delete_item.start;
                    if let Some(mut i) = blocks.find_index(start) {
                        while i < blocks.len() {
                            let Some(mut block) = blocks.get(i) else {
                                break;
                            };
                            let block = block.as_mut();
                            let len = block.len();
                            let Some(next_start) = start.checked_add(len) else {
                                break;
                            };
                            start = next_start;
                            if start > delete_item.end {
                                break;
                            } else {
                                if let Block::Item(item) = block {
                                    if !item.info.is_keep() {
                                        item.gc(self, false);
                                    }
                                    if let Some(merge_blocks) = merge_blocks.as_deref_mut() {
                                        merge_blocks.push(item.id);
                                    }
                                }
                                i += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    fn mark_all(&mut self, txn: &mut TransactionMut) {
        for (_, client_blocks) in txn.store.blocks.iter_mut() {
            for mut block in client_blocks.iter() {
                if let Block::Item(item) = block.as_mut() {
                    if item.is_deleted() {
                        if !item.info.is_keep() {
                            item.gc(self, false);
                        }
                        txn.merge_blocks.push(item.id);
                    }
                }
            }
        }
    }

    /// Marks item with a given [ID] as a candidate for being GCed.
    pub(crate) fn mark(&mut self, id: &ID) {
        let client = self.marked.entry(id.client).or_default();
        client.push(id.clock);
    }

    /// Garbage collects all items marked for GC.
    fn collect_marked(self, txn: &mut TransactionMut) {
        for (client_id, clocks) in self.marked.into_iter() {
            let client = txn.store.blocks.get_client_blocks_mut(client_id);
            for clock in clocks {
                if let Some(index) = client.find_index(clock) {
                    let Some(mut block_ref) = client.get(index) else {
                        continue;
                    };
                    let block = block_ref.as_mut();
                    if let Block::Item(item) = block {
                        if item.is_deleted() {
                            let gc = Block::GC(item.block_range());
                            *block = gc;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod test {
    use crate::block::{ClientID, ItemContent};
    use crate::{Doc, Map, MapPrelim, Transact, ID};

    #[test]
    fn gc_skips_deleted_type_holding_live_child_in_map_and_start() {
        let doc = Doc::with_client_id(1);
        let root = doc.get_or_insert_map("root");
        let (parent_id, child_id) = {
            let mut txn = doc.transact_mut();
            let nested = root.insert(&mut txn, "nested", MapPrelim::default());
            nested.insert(&mut txn, "k", "live_value");
            let parent_id = ID::new(ClientID::new(1), 0);
            let child_id = ID::new(ClientID::new(1), 1);
            // Simulate malformed state where parent Item is marked deleted while child remains live.
            let mut parent_item = txn.store.blocks.get_item(&parent_id).unwrap();
            parent_item.mark_as_deleted();
            assert!(!parent_item.content.all_deleted());
            (parent_id, child_id)
        };

        // Explicit full GC must refuse to free the deleted parent's Box<Branch>.
        {
            let mut txn = doc.transact_mut();
            txn.gc(None);
            let parent_item = txn.store.blocks.get_item(&parent_id).unwrap();
            assert!(
                matches!(parent_item.content, ItemContent::Type(_)),
                "parent Type with live child must not be collected"
            );
            // Dereferencing live child's parent must remain valid (verified under ASan/Miri).
            let child_item = txn.store.blocks.get_item(&child_id).unwrap();
            assert!(!child_item.is_deleted());
            let branch = child_item.parent.as_branch().unwrap();
            assert_eq!(branch.map.len(), 1);
        }

        // Once the child is also deleted, GC can safely collect both.
        {
            let mut txn = doc.transact_mut();
            let child_item = txn.store.blocks.get_item(&child_id).unwrap();
            txn.delete(child_item);
            txn.gc(None);
            let parent_item = txn.store.blocks.get_item(&parent_id).unwrap();
            assert!(matches!(parent_item.content, ItemContent::Deleted(1)));
        }
    }

    #[test]
    fn gc_skips_deleted_type_with_deeply_nested_live_descendant() {
        let doc = Doc::with_client_id(1);
        let root = doc.get_or_insert_map("root");
        let (outer_id, inner_id, leaf_id) = {
            let mut txn = doc.transact_mut();
            let outer = root.insert(&mut txn, "outer", MapPrelim::default());
            let inner = outer.insert(&mut txn, "inner", MapPrelim::default());
            inner.insert(&mut txn, "leaf", "alive");
            let outer_id = ID::new(ClientID::new(1), 0);
            let inner_id = ID::new(ClientID::new(1), 1);
            let leaf_id = ID::new(ClientID::new(1), 2);
            txn.store.blocks.get_item(&outer_id).unwrap().mark_as_deleted();
            txn.store.blocks.get_item(&inner_id).unwrap().mark_as_deleted();
            (outer_id, inner_id, leaf_id)
        };

        {
            let mut txn = doc.transact_mut();
            txn.gc(None);
            assert!(matches!(
                txn.store.blocks.get_item(&outer_id).unwrap().content,
                ItemContent::Type(_)
            ));
            assert!(matches!(
                txn.store.blocks.get_item(&inner_id).unwrap().content,
                ItemContent::Type(_)
            ));
            let leaf = txn.store.blocks.get_item(&leaf_id).unwrap();
            assert!(!leaf.is_deleted());
            assert_eq!(leaf.parent.as_branch().unwrap().map.len(), 1);
        }
    }
}
