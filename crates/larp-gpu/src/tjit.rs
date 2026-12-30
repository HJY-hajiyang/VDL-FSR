//! Trace-JIT probes (`LARP_TJIT_PROFILE=1`): per-frame call counts and time
//! of candidate hot paths, logged with the frame summary. Off by default
//! (its probes cost time on every draw); set `LARP_TJIT_PROFILE=1` / `on`
//! to enable.
//!
//! The counters are reset by [`report`] every time the host logs its frame
//! interval summary, so every line is per frame since the last report.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub const DESCRIPTOR_FILL_GFX: usize = 0;
pub const DESCRIPTOR_FILL_COMPUTE: usize = 1;
pub const DRAW_BIND: usize = 2;
pub const CONSTANT_VIEW: usize = 3;
pub const LAND_RECYCLE: usize = 4;
pub const PRELUDE_FILLS: usize = 5;
pub const PRELUDE_FLUSH: usize = 6;
pub const SMALL_SEND: usize = 7;
pub const TEXTURE_SEND: usize = 8;
pub const HEAP_SEND: usize = 9;
pub const COPY_SEND: usize = 10;
pub const COPY_RECORD: usize = 11;
pub const FEED_COALESCE: usize = 12;
pub const FEED_ASSEMBLE: usize = 13;
pub const EXECUTE: usize = 14;
pub const BIND_REPLAY: usize = 15;
pub const BIND_SETUP: usize = 16;
pub const BIND_TABLE_LISTS: usize = 17;
pub const BIND_PROMOTED: usize = 18;
pub const BIND_MEMORY: usize = 19;
pub const BIND_CONSTANTS: usize = 20;
pub const BIND_ROOT_VIEWS: usize = 21;
pub const BIND_ROOT_UAVS: usize = 22;
pub const TABLE_ENTRIES: usize = 23;
pub const STAGE_SETUP: usize = 24;
pub const STAGE_PLAN: usize = 25;
pub const STAGE_FAST: usize = 26;
pub const STAGE_SLOW: usize = 27;
pub const STAGE_PUT: usize = 28;
pub const STAND_PREP: usize = 29;
pub const STAND_LOOP: usize = 30;
pub const STAND_OWE_PUT: usize = 31;
pub const STAND_RETAKEN: usize = 32;
pub const STAND_COUNTS: usize = 33;
pub const STAND_WORK: usize = 34;
pub const STAND_REUSE: usize = 35;
/// `pipeline::host_pipeline` (its `make::ready`, including any wait).
pub const PIPE_READY: usize = 36;
/// `State::execute_indirect` before `bind`: the indirect arguments' copies, water/parts checks.
pub const INDIRECT_HEAD: usize = 37;
/// `barriers::title_groups`: the title's barrier groups as one call.
pub const BARRIER_GROUPS: usize = 38;
/// `list::with_state`: waiting for the list's state lock.
pub const STATE_LOCK: usize = 39;
/// `barriers::title_groups`: reading the title's groups (`read`, `host_side`, ...).
pub const BARRIER_READ: usize = 40;
/// `barriers::title_groups`: recording the barrier call on the host list.
pub const BARRIER_RECORD: usize = 41;
/// The D3D12 command call of a translated draw, dispatch or indirect execution
/// (`DrawInstanced`, `Dispatch`, `ExecuteIndirect`, ...).
pub const LIST_COMMAND: usize = 42;
/// `State::water_filter` after a dispatch.
pub const WATER_FILTER: usize = 43;
/// `Sent::set`: the D3D12 root view/table binding call.
pub const ROOT_SET: usize = 44;
/// `root_srv` / `root_view`: the memo lookup of a root view's host copy.
pub const ROOT_FIND: usize = 45;
/// `Memo::find_ref`'s cold lookup into `shadow::find_with_span`.
pub const MEMO_FIND: usize = 46;
/// `shadow::buffers` / `buffers_mut`: taking the buffer table's lock.
pub const SHADOW_LOCK: usize = 47;
/// `shadow::lookup`: making a buffer's host copy (allocation and bytes).
pub const SHADOW_MAKE: usize = 48;
/// `shadow::lookup`: `first_sends` (the copy's first upload memory).
pub const SHADOW_FIRST: usize = 49;
/// `resource::hosted`: taking the texture's `making` lock.
pub const HOST_MAKING: usize = 50;
/// `resource::hosted`: `host_texture` (the host copy's allocation).
pub const HOST_TEXTURE: usize = 51;
/// `resource::hosted`: `texevents::object_made`.
pub const HOST_EVENTS: usize = 52;
/// `resource::hosted`: `descriptor::texture_made`.
pub const HOST_DESC: usize = 53;
/// `barriers::read`: one texture entry's `host_side`.
pub const BARRIER_TEX: usize = 54;
/// `rt::structure`: a translated dispatch's structure view lookup.
pub const RT_STRUCT: usize = 55;
/// `rt::map` / `rt::map_read`: taking the structures table's lock.
pub const RT_MAP: usize = 56;
/// `rt::heap_slots`: taking the heap slots' lock.
pub const RT_SLOTS: usize = 57;
/// `shadow::mirrored`: `host.shared_buffer` (the copy's CPU-visible buffer).
pub const SHARED_BUF: usize = 58;
/// `shadow::mirrored`: `card_for` (the copy's card buffer).
pub const CARD_FOR: usize = 59;
/// `resource::hosted`: `twin_texture`.
pub const TWIN: usize = 60;
/// `State::heap_buffers`: the pass itself (after it took the pass lock).
pub const HEAP_PASS: usize = 61;
/// `State::heap_buffers`: waiting for another thread's pass of this frame.
pub const HEAP_WAIT: usize = 62;
/// `shadow::fed_for`: waiting on the fed heap's `MAKING` lock.
pub const FED_WAIT: usize = 63;
/// `shadow::fed_for`: making the fed heap and its first fill.
pub const FED_BODY: usize = 64;
/// `shadow::lookup`: a buffer object's uploaded copy.
pub const UPLOADED_COPY: usize = 65;
/// `shadow::lookup`: a GPU-owned buffer's copy.
pub const OWNED_COPY: usize = 66;
/// `shadow::lookup`: a mirrored copy (CPU buffer + card buffer).
pub const MIRRORED_COPY: usize = 67;
/// `copyheaps::place`: a packed copy's place in a shared heap (and the heap
/// it needs made).
pub const COPY_PLACE: usize = 68;
/// `copyheaps::buffer`: `CreatePlacedResource` of a packed copy.
pub const COPY_MAKE: usize = 69;
/// `draw::heap_buffers`: naming the slots a pass looks at (changes, releases,
/// refreshes; the first pass takes the whole heap).
pub const HEAP_SLOTS: usize = 70;
/// `draw::heap_buffers`: `heappass::premake` (the slots' copies made on the
/// helpers and this thread, and the wait for the last).
pub const HEAP_PREMAKE: usize = 71;
/// `draw::heap_buffers`: the pass's own loop over the named slots.
pub const HEAP_LOOP: usize = 72;
/// `draw::heap_buffers`: the copies' spans and their refresh recording.
pub const HEAP_SPANS: usize = 73;

const SLOTS: usize = 74;
const NAMES: [&str; SLOTS] = [
    "descriptor_fill_gfx",
    "descriptor_fill_compute",
    "draw_bind",
    "table_constants",
    "land_recycle",
    "prelude_fills",
    "prelude_flush",
    "small_send",
    "texture_send",
    "heap_send",
    "copy_send",
    "copy_record",
    "feed_coalesce",
    "feed_assemble",
    "execute",
    "bind_replay",
    "bind_setup",
    "bind_table_lists",
    "bind_promoted",
    "bind_memory",
    "bind_constants",
    "bind_root_views",
    "bind_root_uavs",
    "table_entries",
    "stage_setup",
    "stage_plan",
    "stage_fast",
    "stage_slow",
    "stage_put",
    "stand_prep",
    "stand_loop",
    "stand_owe_put",
    "stand_retaken",
    "stand_counts",
    "stand_work",
    "stand_reuse",
    "pipe_ready",
    "indirect_head",
    "barrier_groups",
    "state_lock",
    "barrier_read",
    "barrier_record",
    "list_command",
    "water_filter",
    "root_set",
    "root_find",
    "memo_find",
    "shadow_lock",
    "shadow_make",
    "shadow_first",
    "host_making",
    "host_texture",
    "host_events",
    "host_desc",
    "barrier_tex",
    "rt_struct",
    "rt_map",
    "rt_slots",
    "shared_buf",
    "card_for",
    "twin",
    "heap_pass",
    "heap_wait",
    "fed_wait",
    "fed_body",
    "uploaded_copy",
    "owned_copy",
    "mirrored_copy",
    "copy_place",
    "copy_make",
    "heap_slots",
    "heap_premake",
    "heap_loop",
    "heap_spans",
];

static CALLS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static NANOS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static CACHE_MISMATCH: AtomicU64 = AtomicU64::new(0);
static TABLE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static TABLE_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static TABLE_REUSE_HITS: AtomicU64 = AtomicU64::new(0);
static TABLE_REUSE_MISSES: AtomicU64 = AtomicU64::new(0);
static STAND_BUILDS: AtomicU64 = AtomicU64::new(0);
static STAND_ENTRIES: AtomicU64 = AtomicU64::new(0);
static STAND_CARRIED: AtomicU64 = AtomicU64::new(0);
static STAND_FOUND: AtomicU64 = AtomicU64::new(0);
static STAND_LIST_ENTRY: AtomicU64 = AtomicU64::new(0);
static STAND_BYTES_WORD: AtomicU64 = AtomicU64::new(0);
static STAND_REC_SAME: AtomicU64 = AtomicU64::new(0);
static STAND_REC_DIFF: AtomicU64 = AtomicU64::new(0);
static REC_SHADOW_HITS: AtomicU64 = AtomicU64::new(0);
static REC_SHADOW_MISSES: AtomicU64 = AtomicU64::new(0);
static REC_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static REC_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
const LIST_PATHS: usize = 13;
static LIST_PATH_TOTAL: [AtomicU64; LIST_PATHS] = [const { AtomicU64::new(0) }; LIST_PATHS];
const LIST_PATH_NAMES: [&str; LIST_PATHS] = [
    "quick",
    "take_staged",
    "take_direct",
    "take_refused",
    "take_gone",
    "const_kept",
    "const_null",
    "const_inheap",
    "const_at",
    "const_none",
    "single",
    "null",
    "title_none",
];

/// Whether the probes are on. Off by default: each probe times every call
/// and counts every record, which slows the draw translation the probes
/// measure. Set `LARP_TJIT_PROFILE=1` / `on`, or the marker file
/// `%APPDATA%\app.skuza.vodka\larp-tjit-profile.on`, to enable them.
#[inline]
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let env = matches!(
            std::env::var("LARP_TJIT_PROFILE").ok().as_deref().map(str::trim),
            Some("1" | "on" | "ON" | "true" | "TRUE" | "yes" | "YES")
        );
        let marker = std::env::var_os("APPDATA")
            .map(|dir| std::path::PathBuf::from(dir).join("app.skuza.vodka").join("larp-tjit-profile.on").is_file())
            .unwrap_or(false);
        env || marker
    })
}

/// Whether the record-plan cache runs: only while the probes are on (its key
/// carries counters that move every list, so it has not hit across frames and
/// its lookups only cost time).
#[inline]
pub fn rec_cache_on() -> bool {
    on() && cache_on()
}

/// Whether the first pattern cache (`tablefill::entries` layout decode) is
/// on. Test build default: on; `LARP_TJIT_CACHE=0` / `off` disables it.
#[inline]
pub fn cache_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("LARP_TJIT_CACHE").ok().as_deref().map(str::trim),
            Some("0" | "off" | "OFF" | "false" | "FALSE" | "no" | "NO")
        )
    })
}

/// Differential check of cache hits (`LARP_TJIT_CHECK=1`): decode again and
/// compare, counting mismatches. Off by default (doubles decode work).
#[inline]
pub fn check_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("LARP_TJIT_CHECK").ok().as_deref().map(str::trim),
            Some("1" | "on" | "ON" | "true" | "TRUE" | "yes")
        )
    })
}

pub fn cache_hit() {
    if on() {
        CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn cache_miss() {
    if on() {
        CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn cache_mismatch() {
    if on() {
        CACHE_MISMATCH.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn table_cache_hit() {
    if on() {
        TABLE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn table_cache_miss() {
    if on() {
        TABLE_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn table_reuse_hit() {
    if on() {
        TABLE_REUSE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn table_reuse_miss() {
    if on() {
        TABLE_REUSE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn rec_cache_hit() {
    if on() {
        REC_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn rec_cache_miss() {
    if on() {
        REC_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

thread_local! {
    static LIST_PATH_LOCAL: RefCell<([u64; LIST_PATHS], u32)> = const { RefCell::new(([0; LIST_PATHS], 0)) };
}

/// Counts one `list_entry` return path (see [`LIST_PATH_NAMES`]).
pub fn note_list_path(path: usize) {
    if !on() || path >= LIST_PATHS {
        return;
    }
    LIST_PATH_LOCAL.with(|l| {
        let mut l = l.borrow_mut();
        l.0[path] += 1;
        l.1 += 1;
        if l.1 >= 256 {
            l.1 = 0;
            for (total, &mine) in LIST_PATH_TOTAL.iter().zip(l.0.iter()) {
                if mine != 0 {
                    total.fetch_add(mine, Ordering::Relaxed);
                }
            }
            l.0 = [0; LIST_PATHS];
        }
    });
}

/// Per-thread stand-loop counters, flushed to the totals every 64 builds.
struct StandLocal {
    counts: [u64; 10],
    builds: u32,
}

thread_local! {
    static STAND_LOCAL: RefCell<StandLocal> = const { RefCell::new(StandLocal { counts: [0; 10], builds: 0 }) };
}

/// Records one `stand()` entry-loop build: entries walked, carried entries,
/// entries found anew, list_entry/bytes_word calls, records equal/different
/// from the list before, and shadow record-cache hits/misses.
pub fn note_stand(
    entries: u64,
    carried: u64,
    found: u64,
    list_entry: u64,
    bytes_word: u64,
    rec_same: u64,
    rec_diff: u64,
    shadow_hit: u64,
    shadow_miss: u64,
) {
    if !on() {
        return;
    }
    STAND_LOCAL.with(|l| {
        let mut l = l.borrow_mut();
        l.counts[0] += 1;
        l.counts[1] += entries;
        l.counts[2] += carried;
        l.counts[3] += found;
        l.counts[4] += list_entry;
        l.counts[5] += bytes_word;
        l.counts[6] += rec_same;
        l.counts[7] += rec_diff;
        l.counts[8] += shadow_hit;
        l.counts[9] += shadow_miss;
        l.builds += 1;
        if l.builds >= 64 {
            l.builds = 0;
            let totals = [
                &STAND_BUILDS,
                &STAND_ENTRIES,
                &STAND_CARRIED,
                &STAND_FOUND,
                &STAND_LIST_ENTRY,
                &STAND_BYTES_WORD,
                &STAND_REC_SAME,
                &STAND_REC_DIFF,
                &REC_SHADOW_HITS,
                &REC_SHADOW_MISSES,
            ];
            for (total, &mine) in totals.iter().zip(&l.counts) {
                if mine != 0 {
                    total.fetch_add(mine, Ordering::Relaxed);
                }
            }
            l.counts = [0; 10];
        }
    });
}

fn mix64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ceb9fe_1a85ec53);
    x ^= x >> 33;
    x
}

/// Shadow record-pattern cache feasibility probe: a thread-local direct-mapped
/// table of 32-byte record fingerprints. Returns whether the record was seen
/// before on this thread. Changes no behaviour.
pub fn record_shadow_hit(record: [u64; 4]) -> bool {
    if !on() {
        return false;
    }
    let h = mix64(record[0])
        ^ mix64(record[1]).rotate_left(17)
        ^ mix64(record[2]).rotate_left(34)
        ^ mix64(record[3]).rotate_left(51)
        | 1;
    REC_SHADOW.with(|t| {
        let mut t = t.borrow_mut();
        if t.is_empty() {
            t.resize(8192, 0);
        }
        let slot = &mut t[(h as usize) & 8191];
        if *slot == h {
            true
        } else {
            *slot = h;
            false
        }
    })
}

thread_local! {
    static REC_SHADOW: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// A timed scope for one slot; drops at the end of the guarded block.
#[must_use = "a probe ends when it is dropped"]
pub struct Scope {
    slot: usize,
    start: Instant,
}

thread_local! {
    /// This thread's nanoseconds per slot so far, for one slow call's own
    /// breakdown (`thin` profile).
    static LOCAL_NANOS: RefCell<[u64; SLOTS]> = const { RefCell::new([0; SLOTS]) };
}

impl Drop for Scope {
    #[inline]
    fn drop(&mut self) {
        let ns = self.start.elapsed().as_nanos() as u64;
        CALLS[self.slot].fetch_add(1, Ordering::Relaxed);
        NANOS[self.slot].fetch_add(ns, Ordering::Relaxed);
        let _ = LOCAL_NANOS.try_with(|l| {
            if let Ok(mut l) = l.try_borrow_mut() {
                l[self.slot] = l[self.slot].wrapping_add(ns);
            }
        });
    }
}

/// This thread's zone times so far (compare with [`since_text`]).
#[derive(Clone, Copy)]
pub struct LocalZones([u64; SLOTS]);

/// This thread's zone times now; zeros when probes are off.
#[inline]
pub fn local_now() -> LocalZones {
    LocalZones(LOCAL_NANOS.try_with(|l| l.try_borrow().map(|l| *l).unwrap_or([0; SLOTS])).unwrap_or([0; SLOTS]))
}

/// The zones that advanced since `before`, as `name ms` (nested zones
/// included), only those of 0.1 ms or more; empty when none.
pub fn since_text(before: &LocalZones) -> String {
    let after = local_now();
    let mut parts: Vec<String> = Vec::new();
    for i in 0..SLOTS {
        let ns = after.0[i].wrapping_sub(before.0[i]);
        if ns >= 100_000 {
            parts.push(format!("{} {:.1}", NAMES[i], ns as f64 / 1e6));
        }
    }
    parts.join(", ")
}

/// Starts timing `slot` when probes are on; `None` otherwise.
#[inline]
pub fn scope(slot: usize) -> Option<Scope> {
    if !on() {
        return None;
    }
    Some(Scope {
        slot,
        start: Instant::now(),
    })
}

/// Logs per-frame calls and time of every slot used since the last report,
/// heaviest first, and resets the counters.
pub fn report(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let mut rows: Vec<(usize, u64, u64)> = Vec::new();
    for i in 0..SLOTS {
        let calls = CALLS[i].swap(0, Ordering::Relaxed);
        let nanos = NANOS[i].swap(0, Ordering::Relaxed);
        if calls != 0 {
            rows.push((i, calls, nanos));
        }
    }
    rows.sort_by(|a, b| b.2.cmp(&a.2));
    for (i, calls, nanos) in rows {
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: {} calls/frame {:.1} ms/frame {:.3} avg {:.2} us/call",
            NAMES[i],
            calls as f64 / frames,
            nanos as f64 / 1e6 / frames,
            nanos as f64 / 1e3 / calls as f64,
        );
    }
    let hits = CACHE_HITS.swap(0, Ordering::Relaxed);
    let misses = CACHE_MISSES.swap(0, Ordering::Relaxed);
    let bad = CACHE_MISMATCH.swap(0, Ordering::Relaxed);
    if hits + misses + bad != 0 {
        let total = (hits + misses + bad).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: layout_cache hits/frame {:.1} misses/frame {:.1} mismatches/frame {:.1} hit_rate {:.1}%",
            hits as f64 / frames,
            misses as f64 / frames,
            bad as f64 / frames,
            100.0 * hits as f64 / total,
        );
    }
    let th = TABLE_CACHE_HITS.swap(0, Ordering::Relaxed);
    let tm = TABLE_CACHE_MISSES.swap(0, Ordering::Relaxed);
    if th + tm != 0 {
        let total = (th + tm).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: table_cache hits/frame {:.1} misses/frame {:.1} hit_rate {:.1}%",
            th as f64 / frames,
            tm as f64 / frames,
            100.0 * th as f64 / total,
        );
    }
    let rh = TABLE_REUSE_HITS.swap(0, Ordering::Relaxed);
    let rm = TABLE_REUSE_MISSES.swap(0, Ordering::Relaxed);
    if rh + rm != 0 {
        let total = (rh + rm).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: table_reuse hits/frame {:.1} misses/frame {:.1} hit_rate {:.1}%",
            rh as f64 / frames,
            rm as f64 / frames,
            100.0 * rh as f64 / total,
        );
    }
    let builds = STAND_BUILDS.swap(0, Ordering::Relaxed);
    let entries = STAND_ENTRIES.swap(0, Ordering::Relaxed);
    let carried = STAND_CARRIED.swap(0, Ordering::Relaxed);
    let found = STAND_FOUND.swap(0, Ordering::Relaxed);
    let list_entry = STAND_LIST_ENTRY.swap(0, Ordering::Relaxed);
    let bytes_word = STAND_BYTES_WORD.swap(0, Ordering::Relaxed);
    let rec_same = STAND_REC_SAME.swap(0, Ordering::Relaxed);
    let rec_diff = STAND_REC_DIFF.swap(0, Ordering::Relaxed);
    if builds != 0 {
        let b = builds as f64;
        let e = entries.max(1) as f64;
        let rd = (rec_same + rec_diff).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: stand_stats builds/frame {:.1} entries/build {:.1} carried% {:.1} found% {:.1} list_entry/frame {:.0} bytes_word/frame {:.0} record_same% {:.1}",
            b / frames,
            entries as f64 / b,
            100.0 * carried as f64 / e,
            100.0 * found as f64 / e,
            list_entry as f64 / frames,
            bytes_word as f64 / frames,
            100.0 * rec_same as f64 / rd,
        );
    }
    let sh = REC_SHADOW_HITS.swap(0, Ordering::Relaxed);
    let sm = REC_SHADOW_MISSES.swap(0, Ordering::Relaxed);
    if sh + sm != 0 {
        let total = (sh + sm).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: record_shadow hits/frame {:.1} misses/frame {:.1} hit_rate {:.1}%",
            sh as f64 / frames,
            sm as f64 / frames,
            100.0 * sh as f64 / total,
        );
    }
    let ch = REC_CACHE_HITS.swap(0, Ordering::Relaxed);
    let cm = REC_CACHE_MISSES.swap(0, Ordering::Relaxed);
    if ch + cm != 0 {
        let total = (ch + cm).max(1) as f64;
        tracing::info!(
            target: "larp_gpu::tjit",
            "tjit: record_plan_cache hits/frame {:.1} misses/frame {:.1} hit_rate {:.1}%",
            ch as f64 / frames,
            cm as f64 / frames,
            100.0 * ch as f64 / total,
        );
    }
    let mut lp = String::new();
    let mut any = false;
    for (i, name) in LIST_PATH_NAMES.iter().enumerate() {
        let c = LIST_PATH_TOTAL[i].swap(0, Ordering::Relaxed);
        if c != 0 {
            if any {
                lp.push(' ');
            }
            any = true;
            lp.push_str(&format!("{name}={:.0}", c as f64 / frames));
        }
    }
    if any {
        tracing::info!(target: "larp_gpu::tjit", "tjit: list_entry_paths/frame {lp}");
    }
}
