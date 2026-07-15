//! A concurrent string interner producing compact [`Symbol`] handles.
//!
//! The design is a fixed number of shards, each an independent `RwLock` over
//! that shard's own state: a lookup map plus an append-only vector of the
//! strings interned in that shard. A [`Symbol`] packs the shard index and the
//! per-shard string index into a single `u32`, so resolving a symbol touches
//! exactly one shard — misses on other shards never serialize behind it, and no
//! string is ever stored twice.
//!
//! **Invariant (append-only):** a shard's `strings` vector only ever grows;
//! entries are never removed, reordered, or mutated. This makes per-shard
//! indices stable for the interner's lifetime. Each string is stored as an
//! `Arc<str>`, so `resolve` hands back a cheap clone of a shared allocation
//! (safe code — no raw pointers, honoring the crate's `#![forbid(unsafe_code)]`)
//! rather than allocating a fresh `String` per call.
//!
//! Sharding keeps write contention low so the interner can be hammered from
//! rayon worker threads in later milestones. The interner uses an explicit
//! handle ([`Interner`]) rather than a global, so there is no hidden mutable
//! static and tests can run in isolation. Resolving a [`Symbol`] back to its
//! string requires the same interner that created it.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// Number of shards. A power of two so the shard index is a cheap mask.
const SHARDS: u32 = 16;

/// Bits reserved for the shard index in a [`Symbol`]. `SHARDS == 1 << 4`.
const SHARD_BITS: u32 = 4;
const SHARD_MASK: u32 = (1 << SHARD_BITS) - 1;

/// A compact, copyable handle to an interned string.
///
/// Symbols are only meaningful relative to the [`Interner`] that produced them.
/// Equal strings interned in the same interner always yield equal symbols.
///
/// The `u32` packs the shard index in the low [`SHARD_BITS`] bits and the
/// per-shard string index in the remaining high bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Symbol(pub u32);

impl Symbol {
    fn new(shard: u32, index: u32) -> Symbol {
        debug_assert!(shard < SHARDS);
        debug_assert!(
            index <= (u32::MAX >> SHARD_BITS),
            "per-shard interner index overflow"
        );
        Symbol((index << SHARD_BITS) | shard)
    }

    fn shard(self) -> usize {
        (self.0 & SHARD_MASK) as usize
    }

    fn index(self) -> usize {
        (self.0 >> SHARD_BITS) as usize
    }
}

/// The per-shard state. Owns both the lookup map and the string storage for the
/// strings hashed into this shard, so a shard is fully self-contained.
#[derive(Default)]
struct Shard {
    /// Map from string to that string's per-shard index.
    map: HashMap<Arc<str>, u32>,
    /// Append-only string storage. `strings[i]` is the string with per-shard
    /// index `i`; never removed or reordered (see module invariant).
    strings: Vec<Arc<str>>,
}

/// A sharded, thread-safe string interner.
pub struct Interner {
    shards: Vec<RwLock<Shard>>,
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    /// Create a new, empty interner.
    pub fn new() -> Self {
        let mut shards = Vec::with_capacity(SHARDS as usize);
        for _ in 0..SHARDS {
            shards.push(RwLock::new(Shard::default()));
        }
        Interner { shards }
    }

    fn shard_index(s: &str) -> u32 {
        // FNV-1a over the bytes, masked to a shard. Cheap and good enough for
        // spreading identifiers across shards.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in s.as_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        (hash as u32) & (SHARDS - 1)
    }

    /// Intern a string, returning its symbol. Interning the same string again
    /// (from any thread) returns the same symbol.
    pub fn intern(&self, s: &str) -> Symbol {
        let shard_idx = Self::shard_index(s);
        let shard = &self.shards[shard_idx as usize];

        // Fast path: a read lock is enough if the string is already present.
        if let Some(&idx) = shard.read().unwrap().map.get(s) {
            return Symbol::new(shard_idx, idx);
        }

        // Slow path: take the write lock and re-check (another thread may have
        // inserted between our read and write).
        let mut guard = shard.write().unwrap();
        if let Some(&idx) = guard.map.get(s) {
            return Symbol::new(shard_idx, idx);
        }

        // Append to this shard's storage and record the index in its map. The
        // `Arc<str>` is shared (not double-stored): the map key and the storage
        // slot hold clones of the same allocation.
        let arc: Arc<str> = Arc::from(s);
        let idx = guard.strings.len() as u32;
        guard.strings.push(Arc::clone(&arc));
        guard.map.insert(arc, idx);
        Symbol::new(shard_idx, idx)
    }

    /// Resolve a symbol to its string, returning a cheap clone of the shared
    /// `Arc<str>` (no per-call `String` allocation).
    ///
    /// # Panics
    /// Panics if the symbol was not produced by this interner.
    pub fn resolve(&self, sym: Symbol) -> Arc<str> {
        Arc::clone(
            self.shards[sym.shard()]
                .read()
                .unwrap()
                .strings
                .get(sym.index())
                .expect("symbol not interned by this interner"),
        )
    }

    /// Number of distinct strings interned so far.
    pub fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.read().unwrap().strings.len())
            .sum()
    }

    /// Whether nothing has been interned yet.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
