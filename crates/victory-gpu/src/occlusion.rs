//! Occlusion queries run on the host (`VICTORY_OCCLUSION=host`; unset or
//! anything else: every occlusion query is answered as before, a million
//! samples passed and binary occlusion "visible").
//!
//! (Ported from Skunk, GPL-3.0-or-later: `VICTORY_OCCLUSION`. Its bookkeeping,
//! read-back ring and tests, fitted to our lists: see "Ours" below.)
//!
//! Why: no query ran on the host, so the title believed everything it tested
//! was visible. It draws what stands behind walls (in the same interior
//! Skunk drew about 5,000 draws a frame against our 7,700, and our frame is
//! bound by the submitting thread), and a light whose glow or flare is faded
//! or sized by the samples its test passed is drawn at full strength (a door
//! keypad's small display as a white glow with a large star-shaped flare;
//! the title has `PS_GlowMask` and `VS_FlareMaskSingleStar` passes). Not yet
//! confirmed by a run here, hence a switch.
//!
//! How: the title's `BeginQuery`/`EndQuery` on an occlusion heap of ours
//! become the same calls on a host query heap of that size, in the host list
//! behind the title's, in order with its draws. `ResolveQueryData` resolves
//! each query into a slot of a read-back ring; the value goes into the
//! title's buffer when the list has run, as the answers before did
//! (`HostList::defer_write`, [`crate::queue::Written::Query`]). Until then the
//! title's buffer holds the last value that query landed (written at the
//! resolve: a title that reads before its result is in reads the frame
//! before's, not a stall), or the old answer for a query that never landed.
//!
//! What the host cannot do is answered as before (the query's last value, or
//! the old answer), and counted in the line every five seconds: a query
//! begun in one host list and ended in another (a list cut at a wait for a
//! memory value, or a query left open in another list), resolved while open
//! or never ended, on a list that is not a graphics one, or with the ring's
//! slot still waiting for its value. A query left open when its host list
//! closes is ended there.
//!
//! Ours: the old answer is our fixed one (`1 << 20` samples, binary 1; we
//! have no `VICTORY_OCCLUSION_SAMPLES`). With the switch off our lists keep
//! their tables as they were (`BeginQuery`/`EndQuery` do nothing, and thin
//! lists do not write them down); with it on, lists are made with tables
//! whose `BeginQuery`/`EndQuery` come here, thin ones included (written down
//! and run in order by the translating threads, `crate::list::thin`). Skunk
//! flushes an indirect execution it holds back before a query; ours holds
//! none back. The host calls are made outside the lock, and the line is
//! every five seconds instead of ten.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Whether occlusion queries run on the host. Said once, the first time it
/// is asked (at the first list made), when the switch is set at all.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let set = std::env::var("VICTORY_OCCLUSION").ok();
        let on = parse_mode(set.as_deref());
        if on {
            tracing::info!("occlusion queries run on the host (VICTORY_OCCLUSION=host)");
        } else if let Some(v) = set {
            tracing::info!(
                "VICTORY_OCCLUSION={v:?} is not \"host\": occlusion queries are answered as before (a million samples)"
            );
        }
        on
    })
}

fn parse_mode(set: Option<&str>) -> bool {
    set.is_some_and(|v| v.trim().eq_ignore_ascii_case("host"))
}

/// Slots of the read-back ring.
const RING: u32 = 1 << 16;

/// Query kinds as the title and the host name them.
pub(crate) const OCCLUSION: u32 = 0;
pub(crate) const BINARY: u32 = 1;

/// A title query (title heap, index).
type Key = (usize, u32);

#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Query {
    /// The host list it is open in, and of which kind.
    open: Option<(usize, u32)>,
    /// Ended on the host at least once: its host data is a result.
    ended: bool,
    /// What it last landed.
    last: Option<u64>,
    /// Resolves of it in flight.
    pending: u32,
}

/// What the host does for a resolve of one query.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    /// Resolve it into this slot of the ring; meanwhile the title's buffer
    /// holds `meanwhile`.
    Host { slot: u32, meanwhile: u64 },
    /// Not on the host: this value.
    Value(u64),
}

/// Counts for the line every five seconds.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Counts {
    begun: u64,
    ended: u64,
    ended_at_close: u64,
    resolved_on_host: u64,
    landed: u64,
    /// Resolved on the host while the query's last resolve had not landed:
    /// the title's buffer holds its previous value until then.
    resolved_before_last_landed: u64,
    /// Answered as before: never landed / not runnable on the host.
    old_answer: u64,
    previous_value: u64,
    split: u64,
    ring_busy: u64,
}

/// The bookkeeping, apart from the host calls (so the tests need no card).
#[derive(Default)]
struct Book {
    heaps: HashMap<usize, Vec<Query>>,
    /// Queries open in each host list.
    open: HashMap<usize, Vec<Key>>,
    /// The ring: which query each slot is for, while it waits.
    slots: Vec<Option<Key>>,
    next: u32,
    counts: Counts,
}

impl Book {
    fn new(ring: u32) -> Book {
        Book { slots: vec![None; ring as usize], ..Book::default() }
    }

    /// A title heap of `count` occlusion queries is known.
    fn heap(&mut self, heap: usize, count: u32) {
        self.heaps.entry(heap).or_insert_with(|| vec![Query::default(); count as usize]);
    }

    /// The title heap goes.
    fn forget(&mut self, heap: usize) {
        self.heaps.remove(&heap);
        for keys in self.open.values_mut() {
            keys.retain(|k| k.0 != heap);
        }
        // Slots in flight land into nothing (no heap is at address 0).
        for slot in self.slots.iter_mut().filter(|s| s.is_some_and(|k| k.0 == heap)) {
            *slot = Some((0, 0));
        }
    }

    /// `BeginQuery` in host list `list`: whether the host begins it.
    fn begin(&mut self, list: usize, (heap, index): Key, kind: u32) -> bool {
        let Some(q) = self.heaps.get_mut(&heap).and_then(|h| h.get_mut(index as usize)) else {
            return false;
        };
        if q.open.is_some() {
            self.counts.split += 1;
            return false;
        }
        q.open = Some((list, kind));
        self.open.entry(list).or_default().push((heap, index));
        self.counts.begun += 1;
        true
    }

    /// `EndQuery` in host list `list`: the kind to end it with on the host,
    /// if it is open there.
    fn end(&mut self, list: usize, (heap, index): Key) -> Option<u32> {
        let q = self.heaps.get_mut(&heap).and_then(|h| h.get_mut(index as usize))?;
        match q.open {
            Some((at, kind)) if at == list => {
                q.open = None;
                q.ended = true;
                if let Some(keys) = self.open.get_mut(&list) {
                    keys.retain(|&k| k != (heap, index));
                }
                self.counts.ended += 1;
                Some(kind)
            }
            Some(_) => {
                self.counts.split += 1;
                None
            }
            None => None,
        }
    }

    /// Host list `list` closes: the queries still open in it, to end there.
    fn closing(&mut self, list: usize) -> Vec<(Key, u32)> {
        let keys = self.open.remove(&list).unwrap_or_default();
        let mut ended = Vec::new();
        for key in keys {
            if let Some(q) = self.heaps.get_mut(&key.0).and_then(|h| h.get_mut(key.1 as usize))
                && let Some((at, kind)) = q.open
                && at == list
            {
                q.open = None;
                q.ended = true;
                ended.push((key, kind));
            }
        }
        self.counts.ended_at_close += ended.len() as u64;
        ended
    }

    /// `ResolveQueryData` of query `key`: on the host (`host` says the list
    /// can) or the value to answer with. `old` is the answer before.
    fn resolve(&mut self, key: Key, host: bool, old: u64) -> Answer {
        let Some(q) = self.heaps.get_mut(&key.0).and_then(|h| h.get_mut(key.1 as usize)) else {
            self.counts.old_answer += 1;
            return Answer::Value(old);
        };
        let meanwhile = q.last.unwrap_or(old);
        let fallback = |c: &mut Counts, q: &Query| {
            if q.last.is_some() {
                c.previous_value += 1;
            } else {
                c.old_answer += 1;
            }
            Answer::Value(meanwhile)
        };
        if !host || !q.ended || q.open.is_some() {
            return fallback(&mut self.counts, q);
        }
        let slot = self.next;
        if self.slots[slot as usize].is_some() {
            self.counts.ring_busy += 1;
            return fallback(&mut self.counts, q);
        }
        self.next = (self.next + 1) % self.slots.len() as u32;
        self.slots[slot as usize] = Some(key);
        if q.pending > 0 {
            self.counts.resolved_before_last_landed += 1;
        }
        q.pending += 1;
        self.counts.resolved_on_host += 1;
        Answer::Host { slot, meanwhile }
    }

    /// The value of `slot` has landed: it is that query's last.
    fn landed(&mut self, slot: u32, value: u64) {
        let Some(key) = self.slots.get_mut(slot as usize).and_then(Option::take) else {
            return;
        };
        self.counts.landed += 1;
        if let Some(q) = self.heaps.get_mut(&key.0).and_then(|h| h.get_mut(key.1 as usize)) {
            q.last = Some(value);
            q.pending = q.pending.saturating_sub(1);
        }
    }
}

/// The host's side: a query heap per title heap, and the read-back ring,
/// mapped for good.
struct Host {
    heaps: HashMap<usize, ID3D12QueryHeap>,
    ring: ID3D12Resource,
    data: *const u64,
}
// SAFETY: D3D12 objects are free-threaded; the mapping is read under the lock.
unsafe impl Send for Host {}

struct State {
    book: Book,
    host: Option<Host>,
}

fn state() -> &'static Mutex<State> {
    static STATE: std::sync::OnceLock<Mutex<State>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State { book: Book::new(RING), host: make_host() }))
}

fn make_host() -> Option<Host> {
    let host = crate::host::host()?;
    let bytes = u64::from(RING) * 8;
    let made = (|| -> windows::core::Result<Host> {
        let mut ring: Option<ID3D12Resource> = None;
        // SAFETY: plain creation and mapping of a read-back buffer.
        unsafe {
            host.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut ring,
            )?;
            let ring = ring.ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            ring.Map(0, Some(&D3D12_RANGE { Begin: 0, End: bytes as usize }), Some(&mut data))?;
            Ok(Host { heaps: HashMap::new(), ring, data: data.cast() })
        }
    })();
    made.inspect_err(|e| tracing::warn!(error = %e, "no read-back ring for occlusion queries: answered as before"))
        .ok()
}

/// The host heap for title heap `heap` (made the first time); none if it is
/// not an occlusion heap of ours or there is no host.
fn host_heap(s: &mut State, heap: usize) -> Option<ID3D12QueryHeap> {
    let count = crate::query::occlusion_count(heap as crate::object::This)?;
    s.book.heap(heap, count);
    let host = s.host.as_mut()?;
    if let Some(h) = host.heaps.get(&heap) {
        return Some(h.clone());
    }
    let device = &crate::host::host()?.device;
    let mut made: Option<ID3D12QueryHeap> = None;
    let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION, Count: count, NodeMask: 0 };
    // SAFETY: plain creation.
    if let Err(e) = unsafe { device.CreateQueryHeap(&desc, &mut made) } {
        tracing::warn!(error = %e, count, "no host heap for occlusion queries");
        return None;
    }
    let made = made?;
    host.heaps.insert(heap, made.clone());
    Some(made)
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

fn is_direct(list: &crate::host::HostList) -> bool {
    // SAFETY: a plain query.
    unsafe { list.list.GetType() == D3D12_COMMAND_LIST_TYPE_DIRECT }
}

/// The title's `BeginQuery`, on host list `list`.
pub(crate) fn begin(list: &crate::host::HostList, heap: usize, kind: u32, index: u32) {
    if !matches!(kind, OCCLUSION | BINARY) || !is_direct(list) {
        return;
    }
    let id = std::ptr::from_ref(list) as usize;
    let begun = {
        let mut s = lock();
        let begun = host_heap(&mut s, heap).filter(|_| s.book.begin(id, (heap, index), kind));
        said(&mut s);
        begun
    };
    if let Some(host_heap) = begun {
        // SAFETY: an open list; the index is inside the heap (the book has it).
        unsafe { list.list.BeginQuery(&host_heap, D3D12_QUERY_TYPE(kind as i32), index) };
    }
}

/// The title's `EndQuery`, on host list `list`.
pub(crate) fn end(list: &crate::host::HostList, heap: usize, kind: u32, index: u32) {
    if !matches!(kind, OCCLUSION | BINARY) {
        return;
    }
    let id = std::ptr::from_ref(list) as usize;
    let ended = {
        let mut s = lock();
        match s.book.end(id, (heap, index)) {
            Some(begun) => s.host.as_ref().and_then(|h| h.heaps.get(&heap)).cloned().map(|h| (h, begun)),
            None => None,
        }
    };
    if let Some((h, begun)) = ended {
        // SAFETY: an open list; the query was begun in it.
        unsafe { list.list.EndQuery(&h, D3D12_QUERY_TYPE(begun as i32), index) };
    }
}

/// Before host list `list` closes: queries left open in it end there
/// (D3D12 wants a query ended in the list it was begun in).
pub(crate) fn closing(list: &crate::host::HostList) {
    if !on() {
        return;
    }
    let id = std::ptr::from_ref(list) as usize;
    let ends: Vec<(ID3D12QueryHeap, u32, u32)> = {
        let mut s = lock();
        let open = s.book.closing(id);
        open.into_iter()
            .filter_map(|((heap, index), kind)| {
                s.host.as_ref().and_then(|h| h.heaps.get(&heap)).cloned().map(|h| (h, kind, index))
            })
            .collect()
    };
    for (h, kind, index) in ends {
        // SAFETY: an open list; the query was begun in it.
        unsafe { list.list.EndQuery(&h, D3D12_QUERY_TYPE(kind as i32), index) };
    }
}

/// The title's `ResolveQueryData` of occlusion queries `first..first+count`
/// into title memory at `at` (8 bytes each, inside the buffer: the caller
/// checked), whose old answer is `old`. False if the heap is not one of ours
/// to run (the caller answers as before).
pub(crate) fn resolve(list: &crate::host::HostList, heap: usize, kind: u32, first: u32, count: u32, at: *mut u8, old: u64) -> bool {
    if !matches!(kind, OCCLUSION | BINARY) {
        return false;
    }
    let runnable = is_direct(list);
    let (host_heap, ring, answers) = {
        let mut s = lock();
        let Some(host_heap) = host_heap(&mut s, heap) else {
            return false;
        };
        let Some(ring) = s.host.as_ref().map(|h| h.ring.clone()) else {
            return false;
        };
        let answers: Vec<Answer> = (0..count).map(|i| s.book.resolve((heap, first + i), runnable, old)).collect();
        said(&mut s);
        (host_heap, ring, answers)
    };
    for (i, answer) in answers.into_iter().enumerate() {
        let to = at.wrapping_add(i * 8);
        let index = first + i as u32;
        match answer {
            Answer::Host { slot, meanwhile } => {
                // The title reads the frame before's until this one lands.
                crate::queue::Written::Value(meanwhile).write(to, 8);
                // SAFETY: an open list; the query has ended on the host; the
                // slot is inside the ring and no other resolve uses it now.
                unsafe {
                    list.list.ResolveQueryData(&host_heap, D3D12_QUERY_TYPE(kind as i32), index, 1, &ring, u64::from(slot) * 8);
                }
                list.defer_write(to, crate::queue::Written::Query(slot), 8);
            }
            Answer::Value(v) => list.defer_write(to, crate::queue::Written::Value(v), 8),
        }
    }
    true
}

/// When the list has run: the value of ring slot `slot`, now that query's
/// last (`crate::queue::Written::Query`).
pub(crate) fn landed(slot: u32) -> u64 {
    let mut s = lock();
    let value = match &s.host {
        // SAFETY: inside the mapped ring; the resolve into it has run.
        Some(h) if slot < RING => unsafe { h.data.add(slot as usize).read_volatile() },
        _ => 0,
    };
    s.book.landed(slot, value);
    value
}

/// A title heap goes (`crate::query`).
pub(crate) fn forget(heap: usize) {
    if !on() {
        return;
    }
    let mut s = lock();
    s.book.forget(heap);
    if let Some(h) = s.host.as_mut() {
        h.heaps.remove(&heap);
    }
}

/// Every five seconds while queries run: what was done with them, and how
/// many the host could not answer (answered as before).
fn said(s: &mut State) {
    static LINE_MS: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LINE_MS.load(Ordering::Relaxed);
    if last == 0 {
        LINE_MS.store(now.max(1), Ordering::Relaxed);
        return;
    }
    if now < last + 5000 {
        return;
    }
    LINE_MS.store(now, Ordering::Relaxed);
    let c = std::mem::take(&mut s.book.counts);
    tracing::info!(
        "occlusion queries on the host (VICTORY_OCCLUSION=host), last 5 s: {} begun, {} ended (+{} at their list's close), \
         {} resolved on the host, {} landed, {} resolved again before the last landed (the title's buffer held \
         the previous value meanwhile); not answered by the host, answered as before: {} with the query's previous value, \
         {} with the old answer (never landed), {} begun and ended in different lists, {} ring slots busy",
        c.begun,
        c.ended,
        c.ended_at_close,
        c.resolved_on_host,
        c.landed,
        c.resolved_before_last_landed,
        c.previous_value,
        c.old_answer,
        c.split,
        c.ring_busy,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode() {
        assert!(!parse_mode(None));
        assert!(!parse_mode(Some("")));
        assert!(!parse_mode(Some("1")));
        assert!(parse_mode(Some("host")));
        assert!(parse_mode(Some(" HOST ")));
    }

    const H: usize = 0x1000;
    const A: usize = 1;
    const B: usize = 2;

    #[test]
    fn a_query_ended_in_its_list_is_resolved_on_the_host_and_lands() {
        let mut b = Book::new(4);
        b.heap(H, 8);
        assert!(b.begin(A, (H, 3), OCCLUSION));
        assert_eq!(b.end(A, (H, 3)), Some(OCCLUSION));
        // Never landed: meanwhile the old answer.
        assert_eq!(b.resolve((H, 3), true, 99), Answer::Host { slot: 0, meanwhile: 99 });
        b.landed(0, 42);
        assert_eq!(b.counts.landed, 1);
        // The next frame's resolve shows 42 until its own lands.
        assert!(b.begin(A, (H, 3), OCCLUSION));
        assert_eq!(b.end(A, (H, 3)), Some(OCCLUSION));
        assert_eq!(b.resolve((H, 3), true, 99), Answer::Host { slot: 1, meanwhile: 42 });
        // Resolved again before that landed.
        assert_eq!(b.resolve((H, 3), true, 99), Answer::Host { slot: 2, meanwhile: 42 });
        assert_eq!(b.counts.resolved_before_last_landed, 1);
        b.landed(2, 7);
        b.landed(1, 5);
        assert_eq!(b.resolve((H, 3), false, 99), Answer::Value(5));
        assert_eq!(b.counts.previous_value, 1);
    }

    #[test]
    fn what_the_host_cannot_run_is_answered_as_before() {
        let mut b = Book::new(4);
        b.heap(H, 2);
        // Never begun, never ended.
        assert_eq!(b.resolve((H, 0), true, 9), Answer::Value(9));
        // Out of the heap, or an unknown heap.
        assert!(!b.begin(A, (H, 5), OCCLUSION));
        assert_eq!(b.resolve((0x2000, 0), true, 9), Answer::Value(9));
        // Still open: not resolved on the host.
        assert!(b.begin(A, (H, 0), OCCLUSION));
        assert_eq!(b.resolve((H, 0), true, 9), Answer::Value(9));
        // Begun in A, ended in B (a cut): not ended on the host there.
        assert_eq!(b.end(B, (H, 0)), None);
        assert_eq!(b.counts.split, 1);
        // Begun again while open: not begun twice.
        assert!(!b.begin(B, (H, 0), OCCLUSION));
        // A's close ends it.
        assert_eq!(b.closing(A), vec![((H, 0), OCCLUSION)]);
        assert_eq!(b.counts.ended_at_close, 1);
        assert!(b.closing(A).is_empty());
        assert!(matches!(b.resolve((H, 0), true, 9), Answer::Host { .. }));
    }

    #[test]
    fn a_busy_ring_slot_is_not_reused() {
        let mut b = Book::new(2);
        b.heap(H, 1);
        assert!(b.begin(A, (H, 0), BINARY));
        assert_eq!(b.end(A, (H, 0)), Some(BINARY));
        assert_eq!(b.resolve((H, 0), true, 1), Answer::Host { slot: 0, meanwhile: 1 });
        assert_eq!(b.resolve((H, 0), true, 1), Answer::Host { slot: 1, meanwhile: 1 });
        assert_eq!(b.resolve((H, 0), true, 1), Answer::Value(1));
        assert_eq!(b.counts.ring_busy, 1);
        b.landed(0, 0);
        assert_eq!(b.resolve((H, 0), true, 1), Answer::Host { slot: 0, meanwhile: 0 });
    }

    #[test]
    fn a_heap_that_goes_takes_its_queries() {
        let mut b = Book::new(2);
        b.heap(H, 1);
        assert!(b.begin(A, (H, 0), OCCLUSION));
        assert_eq!(b.end(A, (H, 0)), Some(OCCLUSION));
        assert!(matches!(b.resolve((H, 0), true, 1), Answer::Host { slot: 0, .. }));
        b.forget(H);
        // Its slot lands into nothing and is free again.
        b.landed(0, 3);
        assert!(b.slots[0].is_none());
        assert_eq!(b.resolve((H, 0), true, 1), Answer::Value(1));
        assert!(b.closing(A).is_empty());
    }
}
