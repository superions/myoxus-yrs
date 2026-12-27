use std::collections::hash_map::{DefaultHasher, RandomState};
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

fn process_random_state() -> &'static RandomState {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    STATE.get_or_init(RandomState::new)
}

/// Per-process randomly keyed hasher for [`crate::block::ClientID`] map keys.
///
/// Replaces the legacy identity hasher (whose fixed top-11-bit `ClientID` mask forced
/// universal SwissTable H2 = `0x7F` hash-flooding collisions) while keeping the
/// `BuildHasherDefault<ClientHasher>` type compatible across public APIs.
pub struct ClientHasher {
    inner: DefaultHasher,
}

impl Default for ClientHasher {
    #[inline]
    fn default() -> Self {
        Self {
            inner: process_random_state().build_hasher(),
        }
    }
}

impl Hasher for ClientHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.inner.finish()
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.inner.write(bytes);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.inner.write_u32(i);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.inner.write_u64(i);
    }
}
