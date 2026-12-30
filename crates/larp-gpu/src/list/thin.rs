//! List calls that only write down their arguments (`LARP_DEFER_LISTS=1`);
//! what they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title's render workers spend most of their time inside our
//! translation of its list calls. An xperf at a heavy spot (12/07,
//! larp-r4-720p): six recording threads about 55% busy each, 72% of their
//! time inside larp and the driver below it, 28% in the title's own code;
//! the title's submitting thread hands them a phase of work and waits for
//! all of them (66% of its time), so the frame is that loop, while the rest
//! of a 36-thread processor sits idle. On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a
//! list of ours ([`Recording::back`]) the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), many
//! lists at a time. A submission waits until its lists are translated
//! (`crate::queue` takes the lists of ours in their place).
//!
//! The design follows Victory's thin lists (`victory_gpu::list::thin`), made
//! for larp's lists without its line of submissions: the title's submitting
//! thread waits at its submission, and translates the list itself if no
//! thread of ours has begun it.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the console's card looks at when the list runs (descriptor heaps,
//! tables, constants, upload memory, indirect arguments) must stay as it is
//! until the list has run. What D3D12 reads at the call is copied at the
//! call: the arrays and structures passed, and the render target, depth and
//! clear views, whose slots may be written again right after. What the
//! title's thread told us just before the call (a table it filled,
//! `crate::tablefill::noted`; a root view's size, `crate::rootsize`) is
//! taken at the call. A rewrite of a global block's table, once a frame,
//! first waits until what was handed over before it is translated
//! ([`drain`]): the rewrite puts a null entry there for a moment.
//!
//! A method not written down here still works: its function reaches the
//! list through `with_state` / `host_list`, which wait until the stream so
//! far is translated and give it the list of ours ([`for_external`]).
//!
//! `LARP_DEFER_LISTS=auto`: lists are written down, and whether threads of
//! ours or the title's own translate them is tried and chosen while the
//! title runs ([`adapt`]).
//!
//! Translating threads: the logical processors less two, at most 8 (the
//! best of 4, 8, 16 and 32 at a heavy spot; more contend inside
//! translation).

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads (384:
/// the best of 128, 384, 1024 and 4096 at a heavy spot).
const CHUNK: usize = 384;

fn chunk() -> usize {
    static C: OnceLock<usize> = OnceLock::new();
    *C.get_or_init(|| {
        std::env::var("LARP_THIN_CHUNK")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n >= 64)
            .unwrap_or(CHUNK)
    })
}

/// Whether list-translation profiling is on (`LARP_THIN_PROFILE=1`, or the
/// marker file `%APPDATA%\app.skuza.vodka\larp-thin-profile.on`; off by
/// default): per-chunk times, calls over 5 ms (op and words), a worker's
/// claim to its first chunk, lock waits, and the workers' states and current
/// ops when a submission waits over 5 ms.
pub(crate) fn profile_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let env = matches!(
            std::env::var("LARP_THIN_PROFILE").ok().as_deref().map(str::trim),
            Some("1" | "on" | "ON" | "true" | "TRUE" | "yes")
        );
        let marker = std::env::var_os("APPDATA")
            .map(|dir| std::path::PathBuf::from(dir).join("app.skuza.vodka").join("larp-thin-profile.on").is_file())
            .unwrap_or(false);
        env || marker
    })
}

thread_local! {
    /// This translator's slot (`MOST_THREADS` for other threads).
    static MY_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST_THREADS) };
}

/// The op each translator slot is in now, plus one (0: between calls); for
/// the wait report (`LARP_THIN_PROFILE`).
static WORKER_OPS: [AtomicU64; MOST_THREADS] = [const { AtomicU64::new(0) }; MOST_THREADS];

static P_CHUNKS: AtomicU64 = AtomicU64::new(0);
static P_CHUNK_US: AtomicU64 = AtomicU64::new(0);
static P_CHUNK_MAX_US: AtomicU64 = AtomicU64::new(0);
static P_CHUNK_SLOW: AtomicU64 = AtomicU64::new(0);
static P_CALLS: AtomicU64 = AtomicU64::new(0);
static P_SLOW_CALLS: AtomicU64 = AtomicU64::new(0);
static P_SLOW_MAX_US: AtomicU64 = AtomicU64::new(0);
static P_SLOW_CPU_US: AtomicU64 = AtomicU64::new(0);
static P_CLAIMS: AtomicU64 = AtomicU64::new(0);
static P_FIRST_US: AtomicU64 = AtomicU64::new(0);
static P_FIRST_MAX_US: AtomicU64 = AtomicU64::new(0);
static P_LOCK_US: AtomicU64 = AtomicU64::new(0);
static P_LOCK_MAX_US: AtomicU64 = AtomicU64::new(0);
static P_LOCK_SLOW: AtomicU64 = AtomicU64::new(0);
static P_WAITS: AtomicU64 = AtomicU64::new(0);

fn prof_chunk(us: u64) {
    P_CHUNKS.fetch_add(1, Relaxed);
    P_CHUNK_US.fetch_add(us, Relaxed);
    P_CHUNK_MAX_US.fetch_max(us, Relaxed);
    if us >= 10_000 {
        P_CHUNK_SLOW.fetch_add(1, Relaxed);
    }
}

fn prof_lock_wait(us: u64) {
    P_LOCK_US.fetch_add(us, Relaxed);
    P_LOCK_MAX_US.fetch_max(us, Relaxed);
    if us >= 2_000 {
        P_LOCK_SLOW.fetch_add(1, Relaxed);
    }
}

/// Logs the translation profile of the interval since the last call and
/// clears it (`LARP_THIN_PROFILE=1`).
pub(crate) fn profile_report() {
    if !profile_on() {
        return;
    }
    let chunks = P_CHUNKS.swap(0, Relaxed);
    let chunk_us = P_CHUNK_US.swap(0, Relaxed);
    let chunk_max = P_CHUNK_MAX_US.swap(0, Relaxed);
    let chunk_slow = P_CHUNK_SLOW.swap(0, Relaxed);
    let calls = P_CALLS.swap(0, Relaxed);
    let slow_calls = P_SLOW_CALLS.swap(0, Relaxed);
    let slow_max = P_SLOW_MAX_US.swap(0, Relaxed);
    let slow_cpu = P_SLOW_CPU_US.swap(0, Relaxed);
    let claims = P_CLAIMS.swap(0, Relaxed);
    let first_us = P_FIRST_US.swap(0, Relaxed);
    let first_max = P_FIRST_MAX_US.swap(0, Relaxed);
    let lock_us = P_LOCK_US.swap(0, Relaxed);
    let lock_max = P_LOCK_MAX_US.swap(0, Relaxed);
    let lock_slow = P_LOCK_SLOW.swap(0, Relaxed);
    let waits = P_WAITS.swap(0, Relaxed);
    if chunks == 0 && calls == 0 && waits == 0 {
        return;
    }
    tracing::info!(
        "thin profile: chunks={chunks} avg={:.2}ms max={:.1}ms over10ms={chunk_slow}; calls={calls} slow>5ms={slow_calls} slow_max={:.1}ms \
         slow_cpu_avg={:.2}ms; claims={claims} first_chunk_avg={:.2}ms first_chunk_max={:.1}ms; lock_avg={:.3}ms lock_max={:.1}ms \
         lock>2ms={lock_slow}; waits>5ms={waits}",
        chunk_us as f64 / 1e3 / chunks.max(1) as f64,
        chunk_max as f64 / 1e3,
        slow_max as f64 / 1e3,
        slow_cpu as f64 / 1e3 / slow_calls.max(1) as f64,
        first_us as f64 / 1e3 / claims.max(1) as f64,
        first_max as f64 / 1e3,
        lock_us as f64 / 1e3 / chunks.max(1) as f64,
        lock_max as f64 / 1e3,
    );
}

/// The calling thread's CPU time (kernel and user), in microseconds.
fn thread_cpu_us() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    // SAFETY: the pseudo-handle of this thread and our own FILETIMEs.
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) } == 0 {
        return 0;
    }
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    (ft(k) + ft(u)) / 10
}

/// Times one call of a stream in [`translate`] while profiling; counts calls
/// over 5 ms with their CPU time, and logs the op and its words when it took
/// 20 ms or more (with `cpu_ms`: near `ms` when the call was doing work,
/// near zero when it was blocked or off the CPU).
struct CallTimer(Option<(std::time::Instant, u64, u64, usize, crate::tjit::LocalZones)>);

impl CallTimer {
    #[inline]
    fn start(op: u64, len: usize) -> Self {
        if !profile_on() {
            return CallTimer(None);
        }
        P_CALLS.fetch_add(1, Relaxed);
        let slot = MY_SLOT.get();
        if slot < MOST_THREADS {
            WORKER_OPS[slot].store(op + 1, Relaxed);
        }
        let zones = crate::tjit::local_now();
        CallTimer(Some((std::time::Instant::now(), thread_cpu_us(), op, len, zones)))
    }
}

impl Drop for CallTimer {
    fn drop(&mut self) {
        let Some((t, cpu_start, op, len, zones)) = self.0 else { return };
        let slot = MY_SLOT.get();
        if slot < MOST_THREADS {
            WORKER_OPS[slot].store(0, Relaxed);
        }
        let us = t.elapsed().as_micros() as u64;
        let cpu_us = thread_cpu_us().saturating_sub(cpu_start);
        if us >= 5_000 {
            P_SLOW_CALLS.fetch_add(1, Relaxed);
            P_SLOW_MAX_US.fetch_max(us, Relaxed);
            P_SLOW_CPU_US.fetch_add(cpu_us, Relaxed);
            if us >= 20_000 {
                let zones = crate::tjit::since_text(&zones);
                tracing::info!(
                    op = op_name(op),
                    words = len,
                    ms = format_args!("{:.1}", us as f64 / 1e3),
                    cpu_ms = format_args!("{:.1}", cpu_us as f64 / 1e3),
                    zones = %if zones.is_empty() { "none".to_owned() } else { zones },
                    "thin profile: a list call took over 20 ms to translate"
                );
            }
        }
    }
}

/// Translating threads with a lock of their own of each table ([`LOCKS`]);
/// more share the last.
const MOST_THREADS: usize = 32;

/// Whether list calls are only written down (`LARP_DEFER_LISTS=1`, with a
/// host device).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_DEFER_LISTS").ok().map(|v| v.trim().to_ascii_lowercase());
        let auto = asked.as_deref() == Some("auto");
        // Default ON in VODKA (benchmarked +6.8% city FPS, 100% GPU util); opt out via `LARP_DEFER_LISTS=0`/`off`.
        let enabled = match asked.as_deref() {
            Some("0" | "off" | "false" | "no") => false,
            _ => true,
        };
        if !enabled {
            return false;
        }
        // Asked for but no host device yet: said, so a tester does not take a run without it
        // for one with it (jfm1894 on #3863; every caller today comes after the device).
        if crate::host::host().is_none() {
            tracing::warn!(asked = asked.as_deref(), "LARP_DEFER_LISTS asked for before the host device was made: off for this run");
            return false;
        }
        let _ = AUTO.set(auto);
        start();
        true
    })
}

mod adapt;

/// `LARP_DEFER_LISTS=auto` ([`adapt`]).
static AUTO: OnceLock<bool> = OnceLock::new();
/// Whether threads of ours translate what is handed over now (always with
/// `LARP_DEFER_LISTS=1`; as [`adapt`] decides with `auto`).
static DEFERRING: AtomicBool = AtomicBool::new(true);
static ADAPT: Mutex<Option<adapt::Adapt>> = Mutex::new(None);

fn deferring() -> bool {
    DEFERRING.load(Relaxed)
}

/// A frame the title presented (`crate::host`'s meter): with
/// `LARP_DEFER_LISTS=auto`, tells [`adapt`], which may switch who translates.
pub(crate) fn frame(now: std::time::Instant) {
    if !AUTO.get().copied().unwrap_or(false) {
        return;
    }
    let mut adapt = held(&ADAPT);
    let adapt = adapt.get_or_insert_with(|| {
        tracing::info!("deferred lists (auto): trying threads of ours and the title's own in turn");
        adapt::Adapt::new(now)
    });
    let verdict = adapt.frame(now, crate::draw::drawn());
    DEFERRING.store(adapt.defer(), Relaxed);
    if let Some(v) = verdict {
        tracing::info!(
            ours = v.defer,
            pairs = v.pairs,
            ours_better_in = v.wins,
            score_ours_over_titles = format_args!("{:.3}", v.ratio),
            "deferred lists (auto): {} translate for the next {} s",
            if v.defer { "threads of ours" } else { "the title's threads" },
            adapt::HOLD.as_secs(),
        );
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Calls COM `IUnknown::AddRef` (vtable slot 1) on a non-null object pointer.
///
/// # Safety
/// `ptr` must be null or point to a live COM `Object` whose vtable slot 1 is `AddRef`.
#[inline]
unsafe fn com_add_ref(ptr: This) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: every console/host COM object starts with a vtable pointer whose
    // slot 1 is `extern "system" fn(This) -> u32` (`AddRef`).
    let vtable = unsafe { (*ptr).table() };
    let add_ref: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(1)) };
    add_ref(ptr);
}

/// Calls COM `IUnknown::Release` (vtable slot 2) on a non-null object pointer.
///
/// # Safety
/// `ptr` must match a prior [`com_add_ref`] call on a live COM `Object`.
#[inline]
unsafe fn com_release(ptr: This) {
    if ptr.is_null() {
        return;
    }
    let vtable = unsafe { (*ptr).table() };
    let release: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(2)) };
    release(ptr);
}

fn release_refs(refs: Vec<usize>) {
    for ptr in refs {
        // SAFETY: every entry came from `Front::retain`, which called `com_add_ref`.
        unsafe { com_release(ptr as This) };
    }
}

/// What a title list keeps: the recording being written and its words not
/// handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    /// COM objects (`Pipeline`, `Resource`, `Heap`, `Signature`, ...) referenced
    /// by `words` that have been `AddRef`d on the title thread and will move
    /// into [`Recording`]'s `inner.refs` at [`Self::hand_over`].
    refs: Vec<usize>,
    /// Last object retained for this recording (avoids redundant atomics on
    /// repeated binds of the same PSO/heap).
    last_ref: usize,
    closed: bool,
    submitted: bool,
    /// Blocks [`allocate_upload`] handed out while nothing was recorded (the
    /// list closed): kept until the next reset, as without the deferral.
    unrecorded: Vec<Vec<u8>>,
}

/// Whether the per-call recording hooks are timed (`LARP_HITCH_HOOKS=1`): off
/// by default, since two `Instant::now()` per title call add up over the many
/// thousands of calls a frame.
fn hooks_timing_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("LARP_HITCH_HOOKS").ok().as_deref().map(str::trim),
            Some("1" | "on" | "ON" | "true" | "TRUE" | "yes")
        )
    })
}

/// Time a title thread spends in the per-call recording hooks (`put`/`put_with`),
/// reported as `hooks_ms` in the hitch line and `hooks` in the 5s breakdown: a
/// frame whose phases are all near zero may show here.
struct HookTime(Option<std::time::Instant>);
impl HookTime {
    #[inline]
    fn start() -> Self {
        HookTime(hooks_timing_on().then(std::time::Instant::now))
    }
}
impl Drop for HookTime {
    #[inline]
    fn drop(&mut self) {
        if let Some(t) = self.0 {
            crate::host::note_hitch_us(crate::host::HITCH_TITLE_HOOKS, t.elapsed().as_micros() as u64);
        }
    }
}

thread_local! {
    /// Recording-hook calls this thread made since the last flush (a count,
    /// not microseconds): how many `put`/`put_with` calls a frame costs.
    static HOOK_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn count_hook_call() {
    HOOK_CALLS.with(|c| c.set(c.get() + 1));
}

/// Hands this thread's hook-call count to the hitch counters.
#[inline]
fn flush_hook_calls() {
    let n = HOOK_CALLS.with(|c| c.replace(0));
    if n != 0 {
        crate::host::note_hitch_us(crate::host::HITCH_HOOK_CALLS, n);
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Pins a COM object pointer (`Pipeline`, `Resource`, `Heap`, `Signature`, ...)
    /// until this recording finishes translating or drops, preventing UAF on
    /// `larp-list-*` translator threads if the title frees the object early.
    #[inline]
    fn retain(&mut self, ptr: This) {
        if self.closed || self.recording.is_none() || ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        if addr == self.last_ref {
            return;
        }
        // SAFETY: title is actively passing this COM pointer into a list call.
        unsafe { com_add_ref(ptr) };
        self.refs.push(addr);
        self.last_ref = addr;
    }

    /// Lets go of the recording there is: one never submitted is not run
    /// any further (its calls are passed over).
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
        }
        self.words.clear();
        self.last_ref = 0;
        let refs = std::mem::take(&mut self.refs);
        if !refs.is_empty() {
            release_refs(refs);
        }
        flush_hook_calls();
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        let recording = Arc::new(Recording::new(kind));
        self.recording = Some(recording);
        self.unrecorded.clear();
        self.closed = false;
        self.submitted = false;
        self.retain(pipeline);
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        let _t = HookTime::start();
        if self.closed || self.recording.is_none() {
            return;
        }
        count_hook_call();
        let full = {
            let words = &mut self.words;
            words.push(op | (args.len() as u64) << 16);
            words.extend_from_slice(args);
            words.len() >= chunk()
        };
        if full {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        let _t = HookTime::start();
        if self.closed || self.recording.is_none() {
            return;
        }
        count_hook_call();
        let full = {
            let words = &mut self.words;
            let at = words.len();
            words.push(0);
            words.extend_from_slice(args);
            for blob in blobs {
                let from = words.len();
                words.resize(from + blob.len().div_ceil(8), 0);
                // SAFETY: the words just made hold the bytes; plain data.
                unsafe {
                    std::ptr::copy_nonoverlapping(blob.as_ptr(), words.as_mut_ptr().add(from).cast(), blob.len())
                };
            }
            let len = (words.len() - at - 1) as u64;
            words[at] = op | len << 16;
            words.len() >= chunk()
        };
        if full {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        flush_hook_calls();
        let fresh = take_word_buf();
        let words = std::mem::replace(&mut self.words, fresh);
        let refs = std::mem::take(&mut self.refs);
        recording.handed.fetch_add(1, Release);
        recording.handed_words.fetch_add(words.len() as u64, Release);
        let schedule = {
            let mut inner = held(&recording.inner);
            inner.chunks.push_back(words);
            if !refs.is_empty() {
                inner.refs.extend(refs);
            }
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if !schedule {
            // A thread (of ours, or the title's) is on it and takes this
            // chunk too, in order.
            return;
        }
        // Not deferring: translated here, at once, as without the deferral
        // ([`adapt`]). Not while this thread rewrites a global table: the
        // translation would wait for the rewrite it is inside.
        if !deferring() && !REWRITING.get() {
            recording.clone().run_guarded();
            return;
        }
        held(&READY).push_back(recording.clone());
        WORK.notify_one();
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Pool> = Mutex::new(Pool::new());

/// The most bytes of streams [`WORDS`] keeps: a stream is usually made with
/// `chunk() + 256` words (5 KiB), so 1,024 of them are 5 MiB. Without a
/// ceiling in bytes, 1,024 streams grown to `16 * CHUNK` words would be kept
/// for good (48 MiB).
const POOL_BYTES: usize = 8 << 20;

/// Streams kept to use again, at most 1,024 and [`POOL_BYTES`].
struct Pool {
    streams: Vec<Vec<u64>>,
    bytes: usize,
}

impl Pool {
    const fn new() -> Self {
        Pool { streams: Vec::new(), bytes: 0 }
    }

    fn take(&mut self) -> Option<Vec<u64>> {
        let s = self.streams.pop()?;
        self.bytes -= s.capacity() * 8;
        Some(s)
    }

    /// Keeps `s` if it fits; else it is freed.
    fn keep(&mut self, mut s: Vec<u64>) {
        let bytes = s.capacity() * 8;
        if self.streams.len() < 1024 && s.capacity() <= 16 * CHUNK && self.bytes + bytes <= POOL_BYTES {
            s.clear();
            self.bytes += bytes;
            self.streams.push(s);
        }
    }
}

/// Thread-local word-buffer cache so recording & translator threads recycle
/// 384-word chunks without hitting the global `WORDS` mutex on every hand-over.
const TLS_WORDS_MAX: usize = 8;
const TLS_WORDS_BATCH: usize = 4;

thread_local! {
    static TLS_WORDS: std::cell::RefCell<Vec<Vec<u64>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_word_buf() -> Vec<u64> {
    if let Ok(Some(buf)) = TLS_WORDS.try_with(|c| c.borrow_mut().pop()) {
        return buf;
    }
    let mut pulled = [const { None }; TLS_WORDS_BATCH];
    let mut n = 0;
    {
        let mut pool = held(&WORDS);
        while n < TLS_WORDS_BATCH {
            if let Some(s) = pool.take() {
                pulled[n] = Some(s);
                n += 1;
            } else {
                break;
            }
        }
    }
    if n == 0 {
        return Vec::with_capacity(chunk() + 256);
    }
    let first = pulled[0].take().unwrap();
    if n > 1 {
        let _ = TLS_WORDS.try_with(|c| {
            let mut local = c.borrow_mut();
            for slot in &mut pulled[1..n] {
                if let Some(s) = slot.take() {
                    local.push(s);
                }
            }
        });
    }
    first
}

fn give_back(streams: Vec<Vec<u64>>) {
    if streams.is_empty() {
        return;
    }
    let mut spill = Vec::new();
    let kept_local = TLS_WORDS.try_with(|c| {
        let mut local = c.borrow_mut();
        for mut s in streams {
            if s.capacity() <= 16 * CHUNK && local.len() < TLS_WORDS_MAX {
                s.clear();
                local.push(s);
            } else {
                spill.push(s);
            }
        }
    });
    if kept_local.is_err() || !spill.is_empty() {
        let mut words = held(&WORDS);
        for s in spill {
            words.keep(s);
        }
    }
}

/// Recordings with words to translate, waiting for a thread.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();

// Ported code: translator demand priority from skuza-oss/vodka v0.7.5
// (926b76cb, `crates/larp-gpu/src/list/thin.rs`, upstream #2091; GPL-3.0),
// adapted to this scheduler: the owner is published per run, not per chunk.

/// Translator priority policy (`LARP_THIN_PRIORITY`):
/// - `Demand` (default / `demand` / `auto`): steady-state `NORMAL` (0) so idle or
///   background list translation never preempts title job/recording threads on busy
///   6C/8C CPUs (#2091), with instant priority inheritance to `ABOVE_NORMAL` (+1)
///   only while a title thread is blocked on the recording a worker translates.
/// - `Normal` (`0` / `normal` / `off`): strictly `NORMAL` (0) at all times.
/// - `NormalUnthrottled` (`normal-unthrottled`): normal priority with the default power request.
/// - `AboveNormal` (`1` / `on` / `above` / `always`): permanently `ABOVE_NORMAL` (+1),
///   this fork's behavior before the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PriorityMode {
    Normal,
    NormalUnthrottled,
    Demand,
    AboveNormal,
}

impl PriorityMode {
    fn parse(asked: Option<&str>) -> Self {
        match asked.map(str::trim) {
            Some("0" | "normal" | "off" | "NORMAL" | "OFF") => Self::Normal,
            Some(
                "1" | "on" | "true" | "above" | "above_normal" | "always" | "ON" | "TRUE" | "ABOVE" | "ABOVE_NORMAL"
                | "ALWAYS",
            ) => Self::AboveNormal,
            Some(s) if s.eq_ignore_ascii_case("normal-unthrottled") => Self::NormalUnthrottled,
            _ => Self::Demand,
        }
    }

    fn disable_throttling(self) -> bool {
        self != Self::Normal
    }

    fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::NormalUnthrottled => "normal-unthrottled",
            Self::Demand => "demand_above_normal",
            Self::AboveNormal => "above_normal",
        }
    }
}

fn priority_mode() -> PriorityMode {
    static MODE: OnceLock<PriorityMode> = OnceLock::new();
    *MODE.get_or_init(|| PriorityMode::parse(std::env::var("LARP_THIN_PRIORITY").ok().as_deref()))
}

fn default_on_flag(asked: Option<&str>) -> bool {
    !asked.is_some_and(|v| ["0", "off", "false", "no"].iter().any(|s| v.trim().eq_ignore_ascii_case(s)))
}

/// `LARP_THIN_LARGEST_FIRST` (default on): of the recordings a submission
/// waits for, translate the largest first; the same size order picks a large
/// recording behind small ones (`early_large`).
fn largest_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| default_on_flag(std::env::var("LARP_THIN_LARGEST_FIRST").ok().as_deref()))
}

/// `LARP_THIN_EARLY_LARGE` (default on): a large recording behind small ones
/// in the ready queue is taken early, alternating with the front so none
/// starves (adapted from vdk 0.9.2, `list/thin.rs` `EarlyLarge`).
fn early_large_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| default_on_flag(std::env::var("LARP_THIN_EARLY_LARGE").ok().as_deref()))
}

/// `LARP_THIN_PRIORITY_HOLD` (default on): a raised translator is not lowered
/// while a submission still waits for a queued recording, nor just before it
/// parks (lowering on a busy processor takes the thread off its core).
fn priority_hold() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| default_on_flag(std::env::var("LARP_THIN_PRIORITY_HOLD").ok().as_deref()))
}

/// Whether a blocked submission's recording still waits in the ready queue.
fn urgent_queued() -> bool {
    WAITING_ON_TRANSLATORS.load(Acquire) != 0
        && held(&READY).iter().any(|r| r.required.load(Acquire) || r.waiters.load(Acquire) != 0)
}

/// Whether the next pick takes the front (after one that took a large
/// recording early). Only touched under `READY`'s lock.
static FRONT_TURN: AtomicBool = AtomicBool::new(false);

/// A worker's next recording from the ready queue: one a submission waits
/// for first (the largest of them with `largest_first`), else with
/// `early_large` a large recording behind small ones.
fn pick_ready(ready: &mut VecDeque<Arc<Recording>>) -> Option<Arc<Recording>> {
    let by_size = largest_first();
    if by_size {
        if let Some(index) = ready
            .iter()
            .enumerate()
            .filter(|(_, r)| r.required.load(Acquire))
            .max_by_key(|(_, r)| r.remaining_work())
            .map(|(i, _)| i)
        {
            return ready.remove(index);
        }
    } else if let Some(index) = ready.iter().position(|r| r.required.load(Acquire)) {
        return ready.remove(index);
    }
    if !by_size || !early_large_on() || ready.len() < 2 {
        return ready.pop_front();
    }
    if FRONT_TURN.swap(false, Relaxed) {
        return ready.pop_front();
    }
    let mut best = 0;
    let mut front = 0;
    let mut largest = 0;
    for (i, r) in ready.iter().take(8).enumerate() {
        if r.demanded() {
            return ready.pop_front();
        }
        let words = r.remaining_work();
        if i == 0 {
            front = words;
        } else if words >= 1536 && words / 2 >= front && words > largest && !r.abandoned.load(Acquire) {
            best = i;
            largest = words;
        }
    }
    if best == 0 {
        return ready.pop_front();
    }
    FRONT_TURN.store(true, Relaxed);
    ready.remove(best)
}

#[inline]
fn pack_owner(slot: usize, epoch: u64) -> u64 {
    ((slot as u64) + 1) | (epoch << 8)
}

#[inline]
fn unpack_owner(packed: u64) -> Option<(usize, u64)> {
    let tag = (packed & 0xff) as usize;
    if tag == 0 || tag > MOST_THREADS {
        return None;
    }
    Some((tag - 1, packed >> 8))
}

fn duplicate_current_thread_handle() -> usize {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, THREAD_SET_INFORMATION};
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handles refer to the current process/thread; `larp-list-*`
    // workers run for the life of the process so the duplicated handle stays valid.
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(proc, GetCurrentThread(), proc, &raw mut handle, THREAD_SET_INFORMATION, 0, 0)
    };
    if ok != 0 {
        return handle as usize;
    }
    // SAFETY: as above.
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(proc, GetCurrentThread(), proc, &raw mut handle, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok != 0 { handle as usize } else { 0 }
}

/// The level a demand boost raises a translator to (`LARP_THIN_BOOST`):
/// `above` (default, +1) ties with the title's threads, which
/// `LARP_TITLE_PRIORITY_MAX` caps at +1; `highest` (+2) puts the awaited
/// translator ahead of them (VIctory Bogdy V2.4 runs AMD with `highest`).
fn boost_level_for(asked: Option<&str>) -> i32 {
    match asked.map(str::trim) {
        Some(v) if v == "2" || v.eq_ignore_ascii_case("highest") => 2,
        _ => 1,
    }
}

fn boost_level() -> i32 {
    static LEVEL: OnceLock<i32> = OnceLock::new();
    *LEVEL.get_or_init(|| boost_level_for(std::env::var("LARP_THIN_BOOST").ok().as_deref()))
}

/// [`set_thread_priority_os`] for a demand boost: [`boost_level`] or normal.
fn set_demand_priority_os(handle: usize, is_self: bool, boosted: bool) -> bool {
    set_thread_level_os(handle, is_self, if boosted { boost_level() } else { 0 })
}

/// `ABOVE_NORMAL` (+1) or `NORMAL` (0).
fn set_thread_priority_os(handle: usize, is_self: bool, above_normal: bool) -> bool {
    set_thread_level_os(handle, is_self, i32::from(above_normal))
}

fn set_thread_level_os(handle: usize, is_self: bool, level: i32) -> bool {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
    let target: HANDLE = if handle != 0 {
        handle as HANDLE
    } else if is_self {
        // SAFETY: pseudo-handle used synchronously on the calling thread.
        unsafe { GetCurrentThread() }
    } else {
        return false;
    };
    // SAFETY: `target` is either this thread's pseudo-handle or a live worker handle.
    unsafe { SetThreadPriority(target, level) != 0 }
}

/// Tail boost's level: `HIGHEST` (+2) raised, `ABOVE_NORMAL` (+1) lowered.
/// The submitter raises a live duplicate; only the worker restores itself.
fn set_tail_priority_os(handle: usize, raise: bool) -> bool {
    let level = if raise { 2 } else { 1 };
    set_thread_level_os(handle, !raise, level)
}

struct WorkerCtrl {
    handle: usize,
    boosted: bool,
    /// Holds the +2 tail boost of this worker (`TailBoost`); dropping it
    /// releases the tail ownership.
    tail: Option<TailPermit>,
}

/// Per-worker priority-inheritance slot.
///
/// `epoch` is even while the worker is between recordings and odd while it is
/// translating one. A waiter (`submitted()`, `Recording::wait()`) can safely
/// raise a preempted worker mid-chunk by matching its active odd `epoch`,
/// using Dekker `SeqCst` ordering so a finishing worker cannot miss the boost.
#[repr(align(64))]
struct WorkerSlot {
    epoch: AtomicU64,
    boosted: AtomicBool,
    ctrl: Mutex<WorkerCtrl>,
}

impl WorkerSlot {
    const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            boosted: AtomicBool::new(false),
            ctrl: Mutex::new(WorkerCtrl { handle: 0, boosted: false, tail: None }),
        }
    }

    fn register_current_thread(&self) {
        let handle = duplicate_current_thread_handle();
        held(&self.ctrl).handle = handle;
    }

    #[inline]
    fn is_boosted(&self) -> bool {
        // After end_recording(), this gate must participate in the booster's
        // SeqCst ordering.
        self.boosted.load(SeqCst)
    }

    fn begin_recording(&self) -> u64 {
        self.epoch.fetch_add(1, SeqCst) + 1
    }

    fn end_recording(&self) {
        self.epoch.fetch_add(1, SeqCst);
    }

    fn boost_if_epoch(&self, ep: u64, is_self: bool) -> bool {
        self.boost_if_epoch_with(ep, is_self, set_demand_priority_os)
    }

    fn boost_if_epoch_with(&self, ep: u64, is_self: bool, set_prio: impl FnOnce(usize, bool, bool) -> bool) -> bool {
        if ep & 1 == 0 || self.epoch.load(Acquire) != ep || self.boosted.load(Acquire) {
            return false;
        }
        let mut ctrl = held(&self.ctrl);
        if ctrl.boosted || self.epoch.load(SeqCst) != ep {
            return false;
        }
        // Publish `boosted` before re-checking `epoch` (Dekker ordering): if
        // the worker finishes `ep` after this point, its subsequent `ensure_normal`
        // observes the boost and restores NORMAL once this lock drops.
        self.boosted.store(true, SeqCst);
        if self.epoch.load(SeqCst) != ep {
            self.boosted.store(false, Release);
            return false;
        }
        if set_prio(ctrl.handle, is_self, true) {
            ctrl.boosted = true;
            BOOSTS.fetch_add(1, Relaxed);
            true
        } else {
            self.boosted.store(false, Release);
            false
        }
    }

    fn ensure_normal(&self) -> bool {
        self.ensure_normal_with(set_thread_priority_os)
    }

    fn ensure_normal_with(&self, mut set_prio: impl FnMut(usize, bool, bool) -> bool) -> bool {
        if !self.is_boosted() {
            return false;
        }
        let mut ctrl = held(&self.ctrl);
        if !ctrl.boosted {
            self.boosted.store(false, Release);
            return false;
        }
        // Only this worker restores its own priority. A zero handle selects
        // GetCurrentThread, also used directly when duplication failed.
        let restored = set_prio(ctrl.handle, true, false) || (ctrl.handle != 0 && set_prio(0, true, false));
        if !restored {
            // Keep the boost recorded for a later work cycle.
            let tail = ctrl.tail.is_some();
            drop(ctrl);
            if tail {
                static TAIL_WARNED: std::sync::Once = std::sync::Once::new();
                TAIL_WARNED.call_once(|| tracing::warn!("deferred lists: could not lower tail priority, keeping the permit"));
            } else {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| tracing::warn!("deferred lists: could not restore normal worker priority"));
            }
            return false;
        }
        // Also releases a +2 donation on a successful retry after a failed restore.
        ctrl.tail = None;
        ctrl.boosted = false;
        self.boosted.store(false, Release);
        true
    }
}

static WORKER_SLOTS: [WorkerSlot; MOST_THREADS] = [const { WorkerSlot::new() }; MOST_THREADS];

/// Demand boosts granted (diagnostics: `boosts()`).
static BOOSTS: AtomicU64 = AtomicU64::new(0);

/// Demand boosts granted since start.
pub(crate) fn boosts() -> u64 {
    BOOSTS.load(Relaxed)
}

/// `LARP_THIN_EARLY_PRIORITY` (default on): a blocking submission marks its
/// recordings as required as soon as it is known (at the start of
/// [`submitted`]), so workers already awake pick them first; off: only once a
/// title thread has waited on them.
fn early_priority() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| default_on_flag(std::env::var("LARP_THIN_EARLY_PRIORITY").ok().as_deref()))
}

/// A narrower experiment than vdk's #3604: one existing demand donation may
/// go from +1 to +2 after a submission's wait timeout on the same required
/// recording. Only translators qualify. Ported from vdk 0.9.2 `list/thin.rs`.
#[derive(Default)]
struct TailBoost {
    owner: Arc<AtomicU64>,
    grants: AtomicU64,
    writers: AtomicUsize,
}

/// Installed and released under the worker's priority lock. Keep ownership
/// through failed OS calls so a second worker can never acquire +2 as well.
struct TailPermit(Arc<AtomicU64>);

impl Drop for TailPermit {
    fn drop(&mut self) {
        self.0.store(0, Release);
    }
}

/// A global table rewrite may hold lanes which a translator needs at a draw.
/// Exclude new upgrades until the writer has released those lanes.
struct TailWriter(&'static TailBoost);

impl Drop for TailWriter {
    fn drop(&mut self) {
        self.0.writers.fetch_sub(1, Release);
    }
}

/// `LARP_THIN_TAIL_BOOST` (default on in `Demand` priority mode): the awaited
/// translator of a required recording goes to `HIGHEST` (+2) after a wait
/// timeout, until the recording ends (or the worker is restored).
fn tail_boost() -> Option<&'static TailBoost> {
    static TAIL: OnceLock<Option<TailBoost>> = OnceLock::new();
    TAIL.get_or_init(|| {
        let asked = std::env::var("LARP_THIN_TAIL_BOOST").ok();
        TailBoost::requested(asked.as_deref(), priority_mode()).then(TailBoost::default)
    })
    .as_ref()
}

impl TailBoost {
    fn requested(asked: Option<&str>, mode: PriorityMode) -> bool {
        mode == PriorityMode::Demand && default_on_flag(asked)
    }

    fn writer(&'static self) -> TailWriter {
        self.writers.fetch_add(1, SeqCst);
        TailWriter(self)
    }

    // Paired with the upgrade's publication and writer check below. A
    // rewrite either prevents the +2 or matches it before taking any lane.
    fn writer_needs_highest(&self) -> bool {
        self.owner.load(SeqCst) != 0
    }

    fn timed_out(
        &self,
        rec: &Recording,
        token: u64,
        slots: &[WorkerSlot],
        set: impl FnOnce(usize, bool) -> bool,
    ) -> bool {
        let Some((slot, epoch)) = unpack_owner(token) else { return false };
        let Some(worker) = slots.get(slot) else { return false };
        if epoch & 1 == 0 || self.owner.load(Relaxed) != 0 || self.writers.load(Relaxed) != 0
            || !rec.required.load(Acquire)
        {
            return false;
        }
        // Never wait for a worker to give up its priority lock on this path.
        let Ok(mut ctrl) = worker.ctrl.try_lock() else { return false };
        if !ctrl.boosted || ctrl.handle == 0 || rec.owner.load(Acquire) != token
            || rec.done() || self.owner.compare_exchange(0, token, SeqCst, Relaxed).is_err()
        {
            return false;
        }
        // As in boost_if_epoch_with: publish before the epoch check. Either
        // the owner has already ended or its finish sees us and takes ctrl
        // before it can start a successor or park at +1.
        if worker.epoch.load(SeqCst) != epoch || self.writers.load(SeqCst) != 0 || !set(ctrl.handle, true) {
            self.owner.store(0, Release);
            return false;
        }
        ctrl.tail = Some(TailPermit(self.owner.clone()));
        self.grants.fetch_add(1, Relaxed);
        BOOSTS.fetch_add(1, Relaxed);
        true
    }

    /// Called after end_recording on the worker. If the streaming budget
    /// already brought it to NORMAL there is nothing to restore.
    fn finish(
        &self,
        worker: &WorkerSlot,
        token: u64,
        set: impl FnMut(usize, bool) -> bool,
        normal: impl FnOnce() -> bool,
    ) {
        if self.owner.load(SeqCst) != token {
            return;
        }
        let ctrl = held(&worker.ctrl);
        if self.owner.load(Acquire) != token {
            return; // a failed or stale donation
        }
        lower_tail(ctrl, set, normal);
    }
}

/// Lowers a +2 tail worker back to +1 (`ABOVE_NORMAL`, the ordinary demand
/// boost); if that fails, restores it to `NORMAL`.
fn lower_tail(
    mut ctrl: MutexGuard<'_, WorkerCtrl>,
    mut set: impl FnMut(usize, bool) -> bool,
    normal: impl FnOnce() -> bool,
) {
    if ctrl.tail.is_none() {
        return;
    }
    // +2 to +1 keeps the ordinary donation and its accounting.
    if set(ctrl.handle, false) || set(0, false) {
        ctrl.tail = None;
        return;
    }
    drop(ctrl);
    // NORMAL accounts for the donation and releases the permit itself.
    normal();
}

/// Clears a worker's ownership of a recording, also on unwind.
struct OwnerGuard<'a> {
    owner: &'a AtomicU64,
    worker: &'a WorkerSlot,
    token: u64,
}

impl Drop for OwnerGuard<'_> {
    fn drop(&mut self) {
        let _ = self.owner.compare_exchange(self.token, 0, Release, Relaxed);
        self.worker.end_recording();
        if let Some(tail) = tail_boost() {
            tail.finish(self.worker, self.token, set_tail_priority_os, || self.worker.ensure_normal());
        }
    }
}

/// Raises the worker translating `rec`, if any, while a title thread waits.
fn boost_owner(rec: &Recording) {
    if priority_mode() != PriorityMode::Demand {
        return;
    }
    if let Some((slot, ep)) = unpack_owner(rec.owner.load(Acquire)) {
        WORKER_SLOTS[slot].boost_if_epoch(ep, false);
    }
}

/// How many title threads are blocked on translators now ([`submitted`],
/// [`Recording::wait`]). Read by the DirectStorage workers' yield
/// (`LARP_DSTORAGE_YIELD_MS`).
static WAITING_ON_TRANSLATORS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether a title thread is blocked on list translators now.
pub fn translators_awaited() -> bool {
    WAITING_ON_TRANSLATORS.load(Relaxed) != 0
}

struct AwaitingTranslators;

impl AwaitingTranslators {
    fn begin() -> Self {
        WAITING_ON_TRANSLATORS.fetch_add(1, AcqRel);
        Self
    }
}

impl Drop for AwaitingTranslators {
    fn drop(&mut self) {
        WAITING_ON_TRANSLATORS.fetch_sub(1, Release);
    }
}


/// Lists of ours no recording uses.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A title list's calls, handed over in chunks, and the list of ours they
/// are made on.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    /// Number of threads currently waiting on [`Self::moved`]; avoids calling
    /// `Condvar::notify_all()` on every chunk when no submitter is waiting.
    waiters: std::sync::atomic::AtomicU32,
    /// Mirror of `inner.back` for lock-free reads once created.
    back_ptr: std::sync::atomic::AtomicUsize,
    /// Told when chunks are translated and when it is done.
    moved: Condvar,
    abandoned: AtomicBool,
    /// Chunks handed over, and translated.
    handed: AtomicU64,
    translated: AtomicU64,
    /// Words handed over, and translated ([`Self::remaining_work`]).
    handed_words: AtomicU64,
    translated_words: AtomicU64,
    /// A submission waits for it (`LARP_THIN_LARGEST_FIRST` /
    /// `LARP_THIN_PRIORITY_HOLD` scheduling).
    required: AtomicBool,
    /// The `larp-list-*` worker translating it now ([`pack_owner`]; 0: none,
    /// or a title thread). A waiter raises that worker ([`boost_owner`]).
    owner: AtomicU64,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Vec<u64>>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// COM objects (`This`) pinned via `AddRef` for the duration of this
    /// recording; released after `CLOSE` finishes translating or on `Drop`.
    refs: Vec<usize>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            waiters: std::sync::atomic::AtomicU32::new(0),
            back_ptr: std::sync::atomic::AtomicUsize::new(0),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            handed: AtomicU64::new(0),
            translated: AtomicU64::new(0),
            handed_words: AtomicU64::new(0),
            translated_words: AtomicU64::new(0),
            required: AtomicBool::new(false),
            owner: AtomicU64::new(0),
        }
    }

    fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// Words handed over not yet translated: the size heuristic of
    /// `largest_first` / `early_large` scheduling (atomics only: called under
    /// the ready queue's lock).
    fn remaining_work(&self) -> u64 {
        self.handed_words.load(Relaxed).saturating_sub(self.translated_words.load(Relaxed))
    }

    /// Whether a submission or a title thread waits for it.
    #[inline]
    fn demanded(&self) -> bool {
        self.required.load(Acquire) || self.waiters.load(Acquire) != 0
    }

    /// The list of ours it went to (null: none yet).
    fn back(&self) -> This {
        let p = self.back_ptr.load(Acquire);
        if p != 0 {
            return p as This;
        }
        held(&self.inner).back as This
    }

    /// Takes it out of [`READY`] if no thread has taken it yet: the caller
    /// translates it ([`Self::run`]).
    fn claim(self: &Arc<Self>) -> bool {
        let mut ready = held(&READY);
        match ready.iter().position(|r| Arc::ptr_eq(r, self)) {
            Some(i) => {
                ready.remove(i);
                true
            }
            None => false,
        }
    }

    /// Waits until the chunks handed over so far are translated (and with
    /// `whole`, until it is done); translates it here if no thread of ours
    /// has taken it.
    fn wait(self: &Arc<Self>, whole: bool) {
        let target = self.handed.load(Acquire);
        let wait_start = std::time::Instant::now();
        loop {
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            if self.claim() {
                self.run_guarded();
                continue;
            }
            let inner = held(&self.inner);
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            // A worker has it: it runs above the title's threads until done.
            // (`ctrl` is never held while taking `inner`, so no lock order.)
            let _awaiting = AwaitingTranslators::begin();
            boost_owner(self);
            self.waiters.fetch_add(1, AcqRel);
            let candidate = tail_boost().map(|tail| (tail, self.owner.load(Acquire)));
            // (Timed: a chunk handed after the check is told too, but a
            // claim of ours races the thread that takes it.)
            let res = self.moved.wait_timeout(inner, std::time::Duration::from_millis(2));
            self.waiters.fetch_sub(1, Release);
            let notified = res.as_ref().is_ok_and(|(_, r)| !r.timed_out());
            drop(res);
            if !notified {
                // A couple of milliseconds of waiting: one existing +1 donation
                // may go to +2, and more translators may be added.
                if wait_start.elapsed() >= std::time::Duration::from_millis(2) {
                    add_workers_for_wait(1);
                    if let Some((tail, token)) = candidate {
                        tail.timed_out(self, token, &WORKER_SLOTS, set_tail_priority_os);
                    }
                }
                if !early_priority() {
                    self.required.store(true, Release);
                }
            }
        }
    }

    fn run_guarded(self: &Arc<Self>) {
        let _z = larp_tracy::zone!("thin: translate a recording");
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run())).is_err() {
            crate::host::fail(format_args!("a thread that translates lists panicked"));
        }
    }

    /// Translates what there is. Combines recording the previous chunk's
    /// completion with popping the next chunk under a single `self.inner` lock.
    fn run(self: &Arc<Self>) {
        let prof = profile_on();
        let run_start = prof.then(std::time::Instant::now);
        let mut first_pending = prof;
        let mut prev: Option<(Vec<u64>, bool)> = None;
        let mut back: This = std::ptr::null();
        loop {
            let (chunk, wake_done) = {
                let lock_t0 = prof.then(std::time::Instant::now);
                let mut inner = held(&self.inner);
                if let Some(t) = lock_t0 {
                    prof_lock_wait(t.elapsed().as_micros() as u64);
                }
                if let Some((done_chunk, closed)) = prev.take() {
                    let done_words = done_chunk.len() as u64;
                    inner.kept.push(done_chunk);
                    self.translated.fetch_add(1, Release);
                    self.translated_words.fetch_add(done_words, Release);
                    let wake = self.waiters.load(Acquire) != 0;
                    if closed {
                        inner.closed = true;
                        let kept = std::mem::take(&mut inner.kept);
                        let next_chunk = inner.chunks.pop_front();
                        let refs = if next_chunk.is_none() {
                            inner.scheduled = false;
                            std::mem::take(&mut inner.refs)
                        } else {
                            Vec::new()
                        };
                        self.done.store(true, Release);
                        self.required.store(false, Release);
                        drop(inner);
                        give_back(kept);
                        if !refs.is_empty() {
                            release_refs(refs);
                        }
                        if wake {
                            self.moved.notify_all();
                        }
                        let Some(next_chunk) = next_chunk else {
                            return;
                        };
                        prev = Some((next_chunk, false));
                        // Re-enter with `next_chunk` already popped below.
                        let (c, _) = prev.take().unwrap();
                        (c, false)
                    } else {
                        let next_chunk = inner.chunks.pop_front();
                        if next_chunk.is_none() {
                            inner.scheduled = false;
                            drop(inner);
                            if wake {
                                self.moved.notify_all();
                            }
                            return;
                        }
                        let next_chunk = next_chunk.unwrap();
                        // At a chunk boundary: if a submission waits for another
                        // recording, put this one back for a free worker and let
                        // the awaited one go first.
                        if !self.demanded()
                            && WAITING_ON_TRANSLATORS.load(Acquire) != 0
                            && urgent_queued()
                        {
                            inner.chunks.push_front(next_chunk);
                            drop(inner);
                            if wake {
                                self.moved.notify_all();
                            }
                            held(&READY).push_back(self.clone());
                            WORK.notify_one();
                            return;
                        }
                        (next_chunk, wake)
                    }
                } else {
                    let Some(chunk) = inner.chunks.pop_front() else {
                        inner.scheduled = false;
                        let wake = self.waiters.load(Acquire) != 0;
                        drop(inner);
                        if wake {
                            self.moved.notify_all();
                        }
                        return;
                    };
                    if inner.back == 0 {
                        let b = back_list(self.kind) as usize;
                        inner.back = b;
                        self.back_ptr.store(b, Release);
                    }
                    back = inner.back as This;
                    (chunk, false)
                }
            };
            if wake_done {
                self.moved.notify_all();
            }
            if first_pending {
                P_CLAIMS.fetch_add(1, Relaxed);
            }
            let chunk_t0 = prof.then(std::time::Instant::now);
            // (A global table is read under [`reading`], at each draw.)
            let (_calls, closed) = translate(back, &chunk, &self.abandoned);
            if let Some(t) = chunk_t0 {
                let us = t.elapsed().as_micros() as u64;
                prof_chunk(us);
                if us >= 20_000 {
                    tracing::info!(
                        kind = self.kind,
                        words = chunk.len(),
                        ms = format_args!("{:.1}", us as f64 / 1e3),
                        "thin profile: a chunk took over 20 ms to translate"
                    );
                }
            }
            if first_pending {
                first_pending = false;
                if let Some(t) = run_start {
                    let us = t.elapsed().as_micros() as u64;
                    P_FIRST_US.fetch_add(us, Relaxed);
                    P_FIRST_MAX_US.fetch_max(us, Relaxed);
                    if us >= 20_000 {
                        tracing::info!(
                            kind = self.kind,
                            ms = format_args!("{:.1}", us as f64 / 1e3),
                            handed = self.handed.load(Relaxed),
                            words = self.remaining_work(),
                            "thin profile: worker claim to first chunk over 20 ms"
                        );
                    }
                }
            }
            prev = Some((chunk, closed));
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                super::close(inner.back as This);
            }
            const BACKS_MOST: usize = 256;
            let keep = {
                let mut backs = held(&BACKS);
                (backs.len() < BACKS_MOST).then(|| backs.push(inner.back)).is_some()
            };
            if !keep {
                // SAFETY: `back_list` made it with `Box::into_raw`; nobody uses it.
                unsafe { drop(Box::from_raw(inner.back as *mut List)) };
            }
        }
        let refs = std::mem::take(&mut inner.refs);
        if !refs.is_empty() {
            release_refs(refs);
        }
    }
}

/// A list of ours, closed (opened by its stream's first call, a reset).
/// One kept is taken only if its host list is of the type `kind`'s queue
/// takes ([`compute_for`]).
fn back_list(kind: u32) -> This {
    let compute = compute_for(kind);
    let kept = {
        let mut backs = held(&BACKS);
        let at = backs.iter().rposition(|&back| {
            // SAFETY: a list of ours nobody uses.
            let host = unsafe { &(*(back as *const List)).host };
            host.as_ref().is_some_and(|host| host.compute == compute)
        });
        at.map(|at| backs.swap_remove(at))
    };
    if let Some(back) = kept {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    Box::into_raw(super::back_list_boxed(kind)).cast_const().cast()
}

thread_local! {
    /// This thread is one of ours that translates.
    static TRANSLATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn threads() -> usize {
    if let Ok(raw) = std::env::var("LARP_THIN_THREADS")
        && let Ok(n) = raw.trim().parse::<usize>()
        && n >= 1
    {
        return n.min(MOST_THREADS);
    }
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    // Empirical 6C/12T A/B benchmark (Ryzen 6C/12T city pure-CPU): 6 translators
    // hit 43.00 median FPS (23.30 ms, cpu_med 6.00 ms) vs 40.80 FPS with 10
    // (+2.20 FPS / +5.4%) because 10 translators oversubscribe 6 physical cores
    // alongside the Xbox title threads. Half logical cores (6 on 12T, 8 on 16T+)
    // keeps both title and translator threads off each other's cores. At least
    // 4: a submission that waits a few ms may add up to [`EXTRA_MOST`] more.
    (cpus / 2).clamp(4, 8)
}

/// The most translators added on demand when a submission waits and the ready
/// queue is long.
const EXTRA_MOST: usize = 4;
/// How long an added translator stays idle before it ends.
const EXTRA_IDLE: std::time::Duration = std::time::Duration::from_millis(300);
/// Bits of the added translators' slots in use (`BASE_THREADS + bit`).
static EXTRA_BITS: AtomicU32 = AtomicU32::new(0);
/// The translators there are at start ([`threads`]).
static BASE_THREADS: AtomicUsize = AtomicUsize::new(0);

fn fast_cores() -> bool {
    static FAST: OnceLock<bool> = OnceLock::new();
    *FAST.get_or_init(|| {
        matches!(
            std::env::var("LARP_THIN_CORES").ok().as_deref().map(str::trim),
            Some("1" | "fast" | "pcores" | "FAST" | "PCORES")
        )
    })
}

/// A translator thread: `index` selects its table lane, `slot_index` its
/// priority slot; an added one (`extra`) ends after [`EXTRA_IDLE`] without
/// work.
fn worker_loop(index: usize, slot_index: usize, extra: bool) {
    let mode = priority_mode();
    TRANSLATOR.set(true);
    MY_SLOT.set(slot_index.min(MOST_THREADS - 1));
    let base = BASE_THREADS.load(Relaxed).max(1);
    SHARD.set(index % base);
    if fast_cores() {
        crate::host::frame_thread();
    }
    if mode.disable_throttling() {
        crate::host::disable_thread_power_throttling();
    }
    if mode == PriorityMode::AboveNormal {
        let _ = set_thread_priority_os(0, true, true);
    }
    let slot = &WORKER_SLOTS[slot_index.min(MOST_THREADS - 1)];
    if mode == PriorityMode::Demand {
        slot.register_current_thread();
    }
    let mut idle_since = std::time::Instant::now();
    loop {
        let mut backlog = false;
        let recording = {
            let mut ready = held(&READY);
            loop {
                if let Some(r) = pick_ready(&mut ready) {
                    backlog = ready.len() > 16;
                    break Some(r);
                }
                // A parked worker is never left raised.
                slot.ensure_normal();
                if extra {
                    if idle_since.elapsed() >= EXTRA_IDLE {
                        break None;
                    }
                    ready = WORK
                        .wait_timeout(ready, std::time::Duration::from_millis(50))
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                } else {
                    ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner());
                }
            }
        };
        let Some(recording) = recording else { break };
        if backlog {
            spawn_extra_workers(2);
        }
        {
            let token = pack_owner(slot_index.min(MOST_THREADS - 1), slot.begin_recording());
            recording.owner.store(token, Release);
            let _owner = OwnerGuard { owner: &recording.owner, worker: slot, token };
            recording.run_guarded();
        }
        // Back to NORMAL before the next (maybe background) recording,
        // except while a submission still waits for a queued one
        // (`LARP_THIN_PRIORITY_HOLD`): it is raised again at once.
        if !(priority_hold() && urgent_queued()) {
            slot.ensure_normal();
        }
        idle_since = std::time::Instant::now();
    }
    slot.ensure_normal();
    if extra {
        let mut ctrl = held(&slot.ctrl);
        if ctrl.handle != 0 {
            // SAFETY: a handle duplicated by `duplicate_current_thread_handle` for this thread.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(ctrl.handle as _) };
            ctrl.handle = 0;
        }
    }
}

/// Adds up to `want` translators for a burst of work; they end after
/// [`EXTRA_IDLE`] idle, at most [`EXTRA_MOST`] together.
fn spawn_extra_workers(want: usize) {
    let base = BASE_THREADS.load(Relaxed);
    if base == 0 || base >= MOST_THREADS {
        return;
    }
    for _ in 0..want {
        let mut bits = EXTRA_BITS.load(Relaxed);
        let bit = loop {
            let free = (!bits) & ((1u32 << EXTRA_MOST) - 1);
            if free == 0 {
                return;
            }
            let bit = free.trailing_zeros();
            match EXTRA_BITS.compare_exchange_weak(bits, bits | (1 << bit), AcqRel, Relaxed) {
                Ok(_) => break bit,
                Err(now) => bits = now,
            }
        };
        let slot_index = base + bit as usize;
        if slot_index >= MOST_THREADS {
            EXTRA_BITS.fetch_and(!(1 << bit), AcqRel);
            return;
        }
        let spawned = std::thread::Builder::new()
            .name(format!("larp-list-x{bit}"))
            .spawn(move || {
                worker_loop(slot_index, slot_index, true);
                EXTRA_BITS.fetch_and(!(1 << bit), AcqRel);
            });
        if let Err(e) = spawned {
            EXTRA_BITS.fetch_and(!(1 << bit), AcqRel);
            tracing::warn!(error = %e, "deferred lists: could not add a translator");
        }
    }
}

/// A submission has waited a couple of milliseconds for `pending` recordings:
/// add translators if the ready queue is long or any recording is awaited.
fn add_workers_for_wait(pending: usize) {
    if BASE_THREADS.load(Relaxed) == 0 {
        return;
    }
    let ready = held(&READY).len();
    if pending > 0 || ready > 16 {
        spawn_extra_workers(2);
    }
}

fn start() {
    let n = threads();
    BASE_THREADS.store(n, Relaxed);
    let mode = priority_mode();
    let fast = fast_cores();
    for i in 0..n {
        let spawned = std::thread::Builder::new()
            .name(format!("larp-list-{i}"))
            .spawn(move || worker_loop(i, i, false));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "deferred lists: a thread less to translate them");
        }
    }
    tracing::info!(
        threads = n,
        extra = EXTRA_MOST,
        priority = mode.label(),
        largest_first = largest_first(),
        early_large = early_large_on(),
        priority_hold = priority_hold(),
        early_priority = early_priority(),
        tail_boost = tail_boost().is_some(),
        disable_throttling = mode.disable_throttling(),
        cores = if fast { "fast" } else { "all" },
        "deferred lists: list calls are written down and translated by threads of ours (LARP_DEFER_LISTS=1, or auto: as tried)"
    );
}

/// The front of a title list whose calls are written down.
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Whether `this` is a title list whose calls are written down.
pub(crate) fn is_front(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: an object whose first field is its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == super::THIN_FUNCTIONS.0.as_ptr().cast() || table == super::NEWER_THIN_FUNCTIONS.0.as_ptr().cast()
}

/// The list of ours to use for `this` now, for a call made outside the
/// stream (a method not written down, an upscaler's or a ray tracing
/// build's recording): what was handed over before is translated first, so
/// the call takes its place in order. `this` itself if it is not a title
/// list written down; null if it has no recording.
pub(crate) fn for_external(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    let front = front(this);
    front.hand_over();
    let Some(recording) = front.recording.clone() else {
        return std::ptr::null();
    };
    recording.wait(false);
    recording.back()
}

/// The list a submission of `this` will name in its place ([`submitted`]):
/// the list of ours of its recording so far (no wait), else `this`.
pub(crate) fn submitted_as(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    match &front(this).recording {
        Some(recording) => recording.back(),
        None => this,
    }
}

/// The lists of ours for the title lists of a submission, in order, each
/// translated to its end (lists not written down as they are).
///
/// Batch-aware submission drain (VODKA Wave 8): closes and marks every front
/// list in the batch upfront, promotes still-queued recordings of this
/// blocking submission to the front of [`READY`] ahead of next-frame lists,
/// and lets the submitting thread steal & translate any queued recording in
/// the batch before ever sleeping on a condvar.
pub(crate) fn submitted(lists: &[This]) -> Vec<This> {
    let thin_t0 = std::time::Instant::now();
    let mut out = Vec::with_capacity(lists.len());
    let mut slots: Vec<Option<Arc<Recording>>> = Vec::with_capacity(lists.len());
    let mut pending: Vec<Arc<Recording>> = Vec::new();
    for &l in lists {
        if !is_front(l) {
            out.push(l);
            slots.push(None);
            continue;
        }
        let front = front(l);
        front.close();
        front.submitted = true;
        if let Some(recording) = front.recording.clone() {
            if !recording.done() {
                pending.push(recording.clone());
            }
            out.push(std::ptr::null());
            slots.push(Some(recording));
        }
    }
    if !pending.is_empty() {
        let _awaiting = AwaitingTranslators::begin();
        if early_priority() {
            for rec in &pending {
                rec.required.store(true, Release);
            }
        }
        // Promote every queued recording in this blocking submission to the
        // front of `READY` (preserving batch order) and immediately claim one
        // for this thread if available.
        let mut first_claimed: Option<Arc<Recording>> = None;
        {
            let mut ready = held(&READY);
            if !ready.is_empty() {
                let mut promoted: Vec<Arc<Recording>> = Vec::new();
                for rec in &pending {
                    if !rec.done()
                        && let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec))
                        && let Some(r) = ready.remove(pos)
                    {
                        promoted.push(r);
                    }
                }
                if let Some((first, rest)) = promoted.split_first() {
                    first_claimed = Some(first.clone());
                    for r in rest.iter().rev() {
                        ready.push_front(r.clone());
                    }
                }
            }
        }
        if let Some(rec) = first_claimed {
            rec.run_guarded();
        }
        // Drain all remaining incomplete recordings: prefer stealing any
        // queued item in this batch over sleeping on an in-flight item.
        let wait_started = std::time::Instant::now();
        let mut logged = false;
        let mut log_at = if profile_on() {
            std::time::Duration::from_millis(5)
        } else {
            std::time::Duration::from_millis(20)
        };
        loop {
            for rec in &pending {
                if rec.done() {
                    rec.required.store(false, Release);
                }
            }
            pending.retain(|r| !r.done());
            if pending.is_empty() {
                break;
            }
            if (!logged || profile_on()) && wait_started.elapsed() >= log_at {
                logged = true;
                if profile_on() {
                    log_at = wait_started.elapsed() + std::time::Duration::from_millis(100);
                }
                let ready_len = held(&READY).len();
                let recs: Vec<String> = pending
                    .iter()
                    .map(|rec| {
                        let owner = rec.owner.load(Acquire);
                        let who = match unpack_owner(owner) {
                            Some((i, _)) => format!("larp-list-{i}"),
                            None => {
                                if owner == 0 {
                                    "none".to_string()
                                } else {
                                    format!("title({owner:#x})")
                                }
                            }
                        };
                        format!(
                            "words={} chunks={}/{} owner={}",
                            rec.remaining_work(),
                            rec.translated.load(Relaxed),
                            rec.handed.load(Relaxed),
                            who
                        )
                    })
                    .collect();
                if profile_on() {
                    P_WAITS.fetch_add(1, Relaxed);
                    // Busy workers: slot number, `+` when boosted, and the op each is in.
                    let workers: String = WORKER_SLOTS
                        .iter()
                        .enumerate()
                        .take(threads() + EXTRA_MOST)
                        .filter_map(|(i, slot)| {
                            let ep = slot.epoch.load(Acquire);
                            if ep & 1 == 0 {
                                return None;
                            }
                            let op = WORKER_OPS[i.min(MOST_THREADS - 1)].load(Relaxed);
                            let name = if op == 0 { "between" } else { op_name(op - 1) };
                            Some(format!(
                                "{i}{}:{name}",
                                if slot.boosted.load(Acquire) { "+" } else { "" }
                            ))
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    tracing::info!(
                        waited_ms = format_args!("{:.1}", wait_started.elapsed().as_secs_f64() * 1e3),
                        pending = pending.len(),
                        ready = ready_len,
                        busy_workers = %workers,
                        extra = EXTRA_BITS.load(Relaxed).count_ones(),
                        recordings = %recs.join(" | "),
                        "deferred lists: a submission waited for its recordings"
                    );
                } else {
                    tracing::info!(
                        waited_ms = format_args!("{:.1}", wait_started.elapsed().as_secs_f64() * 1e3),
                        pending = pending.len(),
                        ready = ready_len,
                        recordings = %recs.join(" | "),
                        "deferred lists: a submission waited for its recordings"
                    );
                }
            }
            let claimed = {
                let mut ready = held(&READY);
                let mut found = None;
                for rec in &pending {
                    if let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec)) {
                        found = ready.remove(pos);
                        break;
                    }
                }
                found
            };
            if let Some(rec) = claimed {
                rec.run_guarded();
                continue;
            }
            // All remaining recordings are actively running on `larp-list-*`
            // threads: raise those workers (upstream #2091 demand priority),
            // then wait briefly on the first one.
            for rec in &pending {
                boost_owner(rec);
            }
            let target = &pending[0];
            let inner = held(&target.inner);
            if !target.done() {
                let candidate = tail_boost().map(|tail| (tail, target.owner.load(Acquire)));
                target.waiters.fetch_add(1, AcqRel);
                let res = target.moved.wait_timeout(inner, std::time::Duration::from_millis(1));
                target.waiters.fetch_sub(1, Release);
                let notified = res.as_ref().is_ok_and(|(_, r)| !r.timed_out());
                drop(res);
                if !notified {
                    // A couple of milliseconds of waiting: one existing +1
                    // donation may go to +2, and more translators may be added.
                    if wait_started.elapsed() >= std::time::Duration::from_millis(2) {
                        add_workers_for_wait(pending.len());
                        if let Some((tail, token)) = candidate {
                            tail.timed_out(target, token, &WORKER_SLOTS, set_tail_priority_os);
                        }
                    }
                    if !early_priority() {
                        target.required.store(true, Release);
                    }
                }
            }
        }
    }
    let mut final_out = Vec::with_capacity(out.len());
    for (i, slot) in slots.into_iter().enumerate() {
        match slot {
            None => final_out.push(out[i]),
            Some(recording) => {
                let back = recording.back();
                if !back.is_null() {
                    final_out.push(back);
                }
            }
        }
    }
    crate::host::note_hitch_us(crate::host::HITCH_THIN_WAIT, thin_t0.elapsed().as_micros() as u64);
    final_out
}

/// Before the title rewrites a global block's table (once a frame): while the
/// returned guard lives, each persistent table this thread writes is kept from
/// the draws being translated, from its first write on ([`table_writing`]).
/// The caller lets one rewrite run at a time (the front end's lock): a rewrite
/// takes tables' locks in the order it writes them. (Waiting first for
/// everything handed over to be translated cost the title's threads ~119 ms a
/// frame at a heavy spot.)
pub(crate) fn drain() -> Option<Rewriting> {
    on().then(Rewriting::begin)
}

/// The title's persistent tables: 62 global blocks, two frame halves each. A
/// set of them is a `u128`; more tables would share locks.
const TABLES: usize = 128;

/// Per persistent table, a lock per translating thread (and one for the
/// others), each on its own cache line: a draw being translated reads a table
/// under its thread's ([`reading`]); a rewrite takes them all. With one lock
/// for all tables every draw stayed out of any rewrite: in a trace of a heavy
/// spot, seven or eight of eight translating threads stood at it a quarter of
/// the time a submission waited for them. A draw holds one table's lock at a
/// time and waits for no other, so a rewrite may take them in any order.
#[repr(align(64))]
struct Shard(std::sync::RwLock<()>);
const SHARDS: usize = MOST_THREADS + 1;
static LOCKS: [[Shard; SHARDS]; TABLES] = [const { [const { Shard(std::sync::RwLock::new(())) }; SHARDS] }; TABLES];

/// The locks a table has in use: one for each translating thread and one for
/// the others.
fn lanes() -> usize {
    static LANES: OnceLock<usize> = OnceLock::new();
    *LANES.get_or_init(|| threads().min(MOST_THREADS) + 1)
}

thread_local! {
    /// This thread's lock of each table.
    static SHARD: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST_THREADS) };
    /// A rewrite is under way on this thread (what it hands over then goes to
    /// threads of ours, whatever [`adapt`] says), the tables it has locked,
    /// and their locks.
    static REWRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCKED: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
    static HELD: std::cell::RefCell<Vec<std::sync::RwLockWriteGuard<'static, ()>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A rewrite of a global table under way on this thread (not `Send`: the locks
/// it takes are the thread's).
pub(crate) struct Rewriting {
    _thread: std::marker::PhantomData<*const ()>,
    /// Excludes new tail (+2) upgrades while the rewrite may hold lanes.
    _tail: Option<TailWriter>,
}

impl Rewriting {
    fn begin() -> Self {
        REWRITING.set(true);
        Rewriting { _thread: std::marker::PhantomData, _tail: tail_boost().map(TailBoost::writer) }
    }
}

impl Drop for Rewriting {
    fn drop(&mut self) {
        REWRITING.set(false);
        LOCKED.set(0);
        HELD.with_borrow_mut(Vec::clear);
    }
}

/// Whether this thread is rewriting a global table.
pub(crate) fn rewriting() -> bool {
    REWRITING.get()
}

/// Persistent table `i` is about to be written on this thread: in a rewrite,
/// no draw reads it until the rewrite ends.
pub(crate) fn table_writing(i: u32) {
    if i as usize >= TABLES {
        // Tables past the locks' count share them (more waiting, no lock missed): said once.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::info!(table = i, locks = TABLES, "deferred lists: a table past the lock count; it shares a lock"));
    }
    let table = i as usize % TABLES;
    if !REWRITING.get() || LOCKED.get() >> table & 1 != 0 {
        return;
    }
    HELD.with_borrow_mut(|held| {
        held.extend(LOCKS[table][..lanes()].iter().map(|s| s.0.write().unwrap_or_else(|e| e.into_inner())));
    });
    LOCKED.set(LOCKED.get() | 1 << table);
}

/// Around a draw's reading of persistent table `i` (`crate::draw`), with
/// calls written down: not while it is rewritten.
pub(crate) fn reading(i: u32) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    if !on() {
        return None;
    }
    let lane = SHARD.get().min(lanes() - 1);
    Some(LOCKS[i as usize % TABLES][lane].0.read().unwrap_or_else(|e| e.into_inner()))
}

// ---------------------------------------------------------------------------
// The words of a call.

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
    /// Retain any COM object pointer carried by this argument.
    #[inline]
    fn retain(self, _front: &mut Front) {}
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64);
impl Word for This {
    #[inline]
    fn word(self) -> u64 {
        self as u64
    }
    #[inline]
    fn unword(w: u64) -> Self {
        w as This
    }
    #[inline]
    fn retain(self, front: &mut Front) {
        front.retain(self);
    }
}
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title
/// calls, and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            let f = front(this);
            $(Word::retain($a, f);)*
            f.put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; made on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    let _ = $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
        /// The name of a plain op (`LARP_THIN_PROFILE`).
        fn plain_name(op: u64) -> Option<&'static str> {
            match op {
                $(n if n == Plain::$op as u64 => Some(stringify!($op)),)*
                _ => None,
            }
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    QUAD_MASK quad_mask = state::quad_mask, (mask: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    BEGIN_QUERY begin_query = super::begin_query, (heap: This, kind: u32, index: u32);
    END_QUERY end_query = super::end_query, (heap: This, kind: u32, index: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64, flags: u32);
    SYNC_CACHE sync_cache = super::sync_cache, (flags: u32, control: u32, address: u64, size: u64);
    SYNC_WAIT sync_wait = super::sync_wait, (flags: u32, control: u32, address: u64, size: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const TABLE: u64 = after(17);
const ROOT_VIEW: u64 = after(18);
// after(19) .. after(21): UAV clears and discards, recorded where the list has them (not in this line:
// its list table leaves those methods unimplemented, so they are not written down).

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A render target or depth view's record: as large as `RtvRecord` (the
/// title's view slots are 128 bytes apart).
const RECORD: usize = size_of::<crate::descriptor::RtvRecord>().div_ceil(8);
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a view slot the title passes (larger than a record).
        unsafe {
            std::ptr::copy_nonoverlapping(
                handle as *const u8,
                words.as_mut_ptr().cast(),
                size_of::<crate::descriptor::RtvRecord>(),
            )
        };
    }
    words
}

// ---------------------------------------------------------------------------
// The methods that write their calls down.

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}

/// A block handed out by [`allocate_upload`]: ours until the list of ours
/// takes it (its stream's `UPLOAD`).
struct Upload(Vec<u8>, u64, u64);

/// As [`super::allocate_upload`]: the block is made now (the title writes
/// it at once); the list of ours keeps it and its state is told its range
/// in order.
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let f = front(this);
    let mut block = vec![0u8; len];
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    if f.closed || f.recording.is_none() {
        // Not null: without the deferral a block is handed out whatever the
        // list's state, and the title reads through what it is given.
        f.unrecorded.push(block);
        return place;
    }
    // (Moving the vector keeps its heap block where it is.)
    let upload = Box::new(Upload(block, place as u64, size));
    f.put(UPLOAD, &[Box::into_raw(upload) as u64]);
    place
}

extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        let f = front(this);
        // SAFETY: the title passes `count` barriers.
        let slice = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        for b in slice {
            f.retain(b.first);
            if b.kind == 1 {
                f.retain(b.second as This);
            }
        }
        f.put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}

/// `D3D12_BARRIER_GROUP` as the title builds it (`crate::barriers`): its
/// records' size by kind (global, texture, buffer).
#[repr(C)]
#[derive(Clone, Copy)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}
const _: () = assert!(size_of::<Group>() == 16);
fn group_record_size(kind: u32) -> Option<usize> {
    match kind {
        0 => Some(16),
        1 => Some(64),
        2 => Some(40),
        _ => None,
    }
}
/// The most groups and records a call has (as `crate::barriers` reads them).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

/// The groups and their records copied: `(count, carried)`, then per group
/// its kind and count, then the records. Not carried (a group of a kind
/// unknown, too many): null groups, which `crate::barriers` takes as a full
/// barrier.
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let carried = !groups.is_null() && count > 0 && count <= MOST_GROUPS && {
        // SAFETY: the title passes `count` groups.
        let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        gs.iter().all(|g| {
            group_record_size(g.kind).is_some() && (g.count == 0 || (!g.records.is_null() && g.count <= MOST_RECORDS))
        })
    };
    if !carried {
        front(this).put(BARRIER_GROUPS, &[u64::from(count), 0]);
        return;
    }
    // SAFETY: as above.
    let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
    let f = front(this);
    let mut heads: Vec<u64> = Vec::with_capacity(gs.len());
    let mut blobs: Vec<&[u8]> = Vec::with_capacity(gs.len());
    for g in gs {
        heads.push(u64::from(g.kind) | u64::from(g.count) << 32);
        let size = group_record_size(g.kind).unwrap_or(0);
        let bytes = bytes_of(g.records, size * g.count as usize);
        // Retain every `ID3D12Resource*` referenced by texture (offset 24, stride 64)
        // or buffer (offset 16, stride 40) barrier records.
        let res_off = match g.kind {
            1 => Some(24usize),
            2 => Some(16usize),
            _ => None,
        };
        if let Some(off) = res_off
            && size >= off + size_of::<usize>()
        {
            for rec in bytes.chunks_exact(size) {
                let raw = usize::from_ne_bytes(rec[off..off + size_of::<usize>()].try_into().unwrap());
                f.retain(raw as This);
            }
        }
        blobs.push(bytes);
    }
    let mut args = vec![u64::from(count), 1];
    args.extend_from_slice(&heads);
    f.put_with(BARRIER_GROUPS, &args, &blobs);
}

extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    let f = front(this);
    if count > 0 {
        // SAFETY: the title passes `count` descriptor heap pointers.
        for &heap in unsafe { std::slice::from_raw_parts(items, count as usize) } {
            f.retain(heap);
        }
    }
    f.put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}

/// A table bound: with the layout of the fill this thread made just before
/// (`crate::tablefill::noted`, taken now: it is this thread's).
fn bind_table(this: This, compute: bool, slot: u32, handle: u64) {
    let noted = crate::tablefill::noted(handle);
    front(this).put(
        TABLE,
        &[u64::from(compute) | u64::from(noted.is_some()) << 1 | u64::from(slot) << 32, handle, noted.unwrap_or(0)],
    );
}
extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
    bind_table(this, true, slot, handle);
}
extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
    bind_table(this, false, slot, handle);
}

/// A root shader resource or unordered access view: with the size the
/// engine's setter stored on this thread (`crate::rootsize`, taken now).
fn root_view(this: This, compute: bool, uav: bool, slot: u32, address: u64) {
    let size = state::root_size(compute, uav, slot, address);
    front(this).put(ROOT_VIEW, &[u64::from(compute) | u64::from(slot) << 32, address, size]);
}
extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
    root_view(this, true, false, slot, address);
}
extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
    root_view(this, false, false, slot, address);
}
extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
    root_view(this, true, true, slot, address);
}
extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
    root_view(this, false, true, slot, address);
}

extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, if given { count as usize } else { 0 })],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views 128 bytes apart.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let f = front(this);
    // SAFETY: checked non-null; the title passes copy locations.
    unsafe {
        f.retain((*dst).resource);
        f.retain((*src).resource);
    }
    let boxed = !source_box.is_null();
    f.put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

// ---------------------------------------------------------------------------
// The calls made of the words.

/// The name of a recorded op (`LARP_THIN_PROFILE`).
fn op_name(op: u64) -> &'static str {
    if let Some(name) = plain_name(op) {
        return name;
    }
    match op {
        RESET => "RESET",
        CLOSE => "CLOSE",
        UPLOAD => "UPLOAD",
        BARRIER => "BARRIER",
        BARRIER_GROUPS => "BARRIER_GROUPS",
        VIEWPORTS => "VIEWPORTS",
        SCISSORS => "SCISSORS",
        BLEND_FACTOR => "BLEND_FACTOR",
        HEAPS => "HEAPS",
        COMPUTE_CONSTANTS => "COMPUTE_CONSTANTS",
        GRAPHICS_CONSTANTS => "GRAPHICS_CONSTANTS",
        INDEX_BUFFER => "INDEX_BUFFER",
        VERTEX_BUFFERS => "VERTEX_BUFFERS",
        TARGETS => "TARGETS",
        CLEAR_RTV => "CLEAR_RTV",
        CLEAR_DSV => "CLEAR_DSV",
        COPY_TEXTURE => "COPY_TEXTURE",
        TABLE => "TABLE",
        ROOT_VIEW => "ROOT_VIEW",
        _ => "UNKNOWN",
    }
}

/// Makes the calls of a stream on `list`: how many, and whether the last
/// one closed it. A recording let go of passes its calls over (all but
/// its reset and close, and the upload blocks it took).
fn translate(list: This, stream: &[u64], abandoned: &AtomicBool) -> (u64, bool) {
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = abandoned.load(Acquire);
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..(i + 1 + len).min(stream.len())];
        i += 1 + len;
        calls += 1;
        let _timer = CallTimer::start(op, len);
        if calls % 64 == 0 {
            skip = abandoned.load(Acquire);
        }
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let Upload(block, place, size) = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours, which this thread translates.
            let back = unsafe { &mut *list.cast_mut().cast::<List>() };
            back.uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
            if back.host.is_some() && !skip {
                back.state.lock().unwrap_or_else(|e| e.into_inner()).upload_block(place, size);
            }
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if run_plain(op, list, w) {
            continue;
        }
        let n = w.first().map_or(0, |&n| n as usize);
        match op {
            RESET => {
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                super::reset(list, allocator, w[0] as This);
            }
            CLOSE => {
                super::close(list);
                closed = true;
            }
            BARRIER => {
                super::barrier(list, n as u32, at_or(w, 1));
            }
            BARRIER_GROUPS => {
                let carried = w.get(1) == Some(&1);
                if !carried {
                    super::barrier_groups(list, n as u32, std::ptr::null());
                    continue;
                }
                let mut groups: Vec<Group> = Vec::with_capacity(n);
                let mut from = 2 + n;
                for k in 0..n {
                    let head = w[2 + k];
                    let (kind, count) = (head as u32, (head >> 32) as u32);
                    let bytes = group_record_size(kind).unwrap_or(0) * count as usize;
                    groups.push(Group { kind, count, records: at(w, from, bytes) });
                    from += bytes.div_ceil(8);
                }
                super::barrier_groups(list, n as u32, groups.as_ptr().cast());
            }
            VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
            SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
            BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
            HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
            COMPUTE_CONSTANTS => {
                state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            GRAPHICS_CONSTANTS => {
                state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            TABLE => {
                let (compute, noted, slot) = (w[0] & 1 != 0, w[0] & 2 != 0, (w[0] >> 32) as u32);
                let (handle, layout) = (w[1], noted.then_some(w[2]));
                with_state(list, |_, s| s.set_table_noted(compute, slot, handle, layout));
            }
            ROOT_VIEW => {
                let (compute, slot) = (w[0] & 1 != 0, (w[0] >> 32) as u32);
                let (address, size) = (w[1], w[2]);
                with_state(list, |_, s| s.set_view(compute, slot, address, size));
            }
            INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
            VERTEX_BUFFERS => {
                let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
            }
            CLEAR_RTV => {
                super::clear_rtv(list, w[1..].as_ptr() as u64, at_or(w, 1 + RECORD), n as u32, at(w, 1 + RECORD + 2, n));
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others
/// with the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = quad_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 56] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (28, begin_query as *const ()),
    (29, end_query as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_srv as *const ()),
    (44, graphics_srv as *const ()),
    (45, compute_uav as *const ()),
    (46, graphics_uav as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, list_reset_x as *const ()),
    // (Kept as they are, written here so the table says so: they do not
    // touch the list.)
    (33, super::ignored_state as *const ()),
    (34, super::ignored_state as *const ()),
    (73, super::ignored_state as *const ()),
    (124, super::ignored_state as *const ()),
];

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn the_pool_keeps_at_most_its_bytes() {
        let mut pool = Pool::new();
        // 1,024 streams grown to the most a stream may be kept at: 48 MiB
        // without the ceiling.
        for _ in 0..1024 {
            pool.keep(Vec::with_capacity(16 * CHUNK));
        }
        assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        // Bigger than a stream is kept at: freed.
        let before = pool.streams.len();
        let mut pool2 = Pool::new();
        pool2.keep(Vec::with_capacity(16 * CHUNK + 1));
        assert!(pool2.streams.is_empty() && pool2.bytes == 0);
        // Taking gives the bytes back, and room for another.
        let s = pool.take().expect("a stream kept");
        assert!(s.is_empty());
        assert_eq!(pool.streams.len(), before - 1);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        pool.keep(s);
        assert_eq!(pool.streams.len(), before);
        assert!(pool.bytes <= POOL_BYTES);
    }

    #[test]
    fn streams_of_the_usual_size_are_kept_as_before() {
        let mut pool = Pool::new();
        for _ in 0..2000 {
            pool.keep(Vec::with_capacity(chunk() + 256));
        }
        // The count, not the bytes, is what stops them (5 MiB < 8 MiB).
        assert_eq!(pool.streams.len(), 1024);
        assert!(pool.bytes <= POOL_BYTES);
        while pool.take().is_some() {}
        assert_eq!(pool.bytes, 0);
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    /// Methods of the list table that a list written down may keep as they
    /// are: they do not touch the list's host side, or only for PIX (a
    /// front list has no host list, so its markers are logged only).
    fn kept_as_is() -> [*const (); 6] {
        [
            super::super::list_query as *const (),
            super::super::list_release as *const (),
            object::parent_device as *const (),
            super::super::list_type as *const (),
            super::super::ignored_state as *const (),
            super::super::driver_hint as *const (),
        ]
    }

    /// Every method the list table implements is written down by a list
    /// whose calls are written down, or is one of [`kept_as_is`]: a method
    /// added to the table later and not written down would reach the front
    /// list, which has no host list, and its call would be lost.
    #[test]
    fn every_implemented_list_method_is_written_down_or_kept_on_purpose() {
        let missing = object::d3d12_object(object::missing_table::<LIST, 160>());
        let kept = kept_as_is();
        for newer in [false, true] {
            let plain = super::super::list_table(newer);
            let thin = table(newer);
            for slot in 0..160 {
                if plain[slot] == missing[slot] {
                    assert_eq!(thin[slot], missing[slot], "slot {slot} (newer {newer}) is new in the thin table only");
                    continue;
                }
                if kept.contains(&plain[slot]) {
                    continue;
                }
                assert_ne!(
                    thin[slot], plain[slot],
                    "slot {slot} (newer {newer}): implemented by the list table but not written down (thin::MINE)"
                );
            }
        }
    }
}

#[cfg(test)]
mod table_lock_tests {
    use super::*;

    /// No lock of table `i` is held for writing.
    fn free(i: usize) -> bool {
        LOCKS[i][..lanes()].iter().all(|s| s.0.try_read().is_ok())
    }

    #[test]
    fn a_rewrite_keeps_draws_from_the_tables_it_writes_and_no_others() {
        // Outside a rewrite nothing is taken.
        table_writing(6);
        assert!(free(6));
        let rewrite = Rewriting::begin();
        assert!(free(6) && free(9));
        table_writing(6);
        table_writing(6);
        assert!(!free(6) && free(9));
        // A second table of the same rewrite (a block's setter binding another).
        table_writing(9);
        assert!(!free(6) && !free(9));
        drop(rewrite);
        assert!(free(6) && free(9) && !rewriting());
    }
}

#[cfg(test)]
mod upload_tests {
    use super::super::*;

    fn closed_list() -> Box<List> {
        let mut list = Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            thin: thin::Front::default(),
        });
        list.thin.closed = true;
        list
    }

    /// A list closed (or never recorded) still gets a block, aligned and
    /// kept until its next reset, as without the deferral: the title reads
    /// through the pointer it is given.
    #[test]
    fn a_closed_list_still_gets_an_upload_block() {
        let list = closed_list();
        let this: This = (&*list as *const List).cast();
        let place = super::allocate_upload(this, 100, 256);
        assert!(!place.is_null());
        assert_eq!(place as usize % 256, 0);
        // SAFETY: 100 bytes were handed out.
        unsafe { std::ptr::write_bytes(place, 0xab, 100) };
        assert_eq!(list.thin.unrecorded.len(), 1);
        assert!(list.thin.words.is_empty(), "nothing is written down on a closed list");
    }

    #[test]
    fn deferred_recording_pins_com_objects_until_drop() {
        use std::sync::atomic::{AtomicBool, Ordering};
        #[repr(C)]
        struct Dummy {
            object: Object,
            dropped: *const AtomicBool,
        }
        impl Drop for Dummy {
            fn drop(&mut self) {
                unsafe { (*self.dropped).store(true, Ordering::SeqCst) };
            }
        }
        extern "system" fn dummy_release(this: This) -> u32 {
            object::release_boxed::<Dummy>(this)
        }
        static DUMMY_TABLE: Table<8> = {
            let mut f = object::missing_table::<{ object::PIPELINE }, 8>();
            f[2] = dummy_release as *const ();
            Table(f)
        };

        let dropped = AtomicBool::new(false);
        let dummy = Box::into_raw(Box::new(Dummy {
            object: Object::new(&DUMMY_TABLE),
            dropped: &dropped,
        }))
        .cast_const()
        .cast::<Object>();
        object::add_ref(dummy); // title's initial ref = 1

        let mut list = closed_list();
        let this: This = (&*list as *const List).cast();
        // Closed list must not retain.
        list.thin.retain(dummy);
        assert!(list.thin.refs.is_empty());

        // Begin a recording and bind `dummy` as pipeline.
        list.thin.begin(0, dummy);
        // Repeated consecutive bind is deduplicated (still 1 retained ref).
        super::set_pipeline(this, dummy);
        assert_eq!(list.thin.refs.len(), 1);

        // Simulate title releasing its own reference while the deferred recording is still live!
        assert_eq!(dummy_release(dummy), 1);
        assert!(!dropped.load(Ordering::SeqCst), "recording must keep COM object alive");

        // Leaving/dropping the recording must release the pinned ref and free `Dummy`.
        list.thin.leave();
        assert!(dropped.load(Ordering::SeqCst), "pinned COM object must be released when recording ends");
    }
}

/// Ported from skuza-oss/vodka v0.7.5 `scheduler_tests` (the priority part).
#[cfg(test)]
mod priority_tests {
    use super::*;

    #[test]
    fn translator_priority_modes_parse() {
        for asked in [None, Some("fast"), Some("Normal"), Some(""), Some("demand"), Some("auto")] {
            assert_eq!(PriorityMode::parse(asked), PriorityMode::Demand);
        }
        for asked in ["normal", "NORMAL", " normal ", "0", "off", "OFF"] {
            assert_eq!(PriorityMode::parse(Some(asked)), PriorityMode::Normal);
        }
        for asked in ["1", "on", "true", "above", "above_normal", "always", " ABOVE "] {
            assert_eq!(PriorityMode::parse(Some(asked)), PriorityMode::AboveNormal);
        }
        for asked in ["normal-unthrottled", " NORMAL-UNTHROTTLED "] {
            let mode = PriorityMode::parse(Some(asked));
            assert_eq!(mode, PriorityMode::NormalUnthrottled);
            assert!(mode.disable_throttling());
        }
        assert!(!PriorityMode::Normal.disable_throttling());
        assert!(PriorityMode::Demand.disable_throttling());
    }

    #[test]
    fn demand_boost_level_reads_its_switch() {
        for asked in [None, Some(""), Some("above"), Some("1"), Some("x")] {
            assert_eq!(boost_level_for(asked), 1);
        }
        for asked in ["highest", " HIGHEST ", "2"] {
            assert_eq!(boost_level_for(Some(asked)), 2);
        }
    }

    #[test]
    fn worker_priority_inheritance_boosts_matching_epoch_and_restores_cleanly() {
        use std::sync::atomic::AtomicI32;

        let slot = WorkerSlot::new();
        held(&slot.ctrl).handle = 0x1234;
        let level = AtomicI32::new(0);
        let calls = AtomicU64::new(0);
        let mock_set = |handle: usize, is_self: bool, above: bool| {
            if handle == 0 && !is_self {
                return false;
            }
            calls.fetch_add(1, Relaxed);
            level.store(i32::from(above), Relaxed);
            true
        };

        // Even epoch (idle): external boost is rejected.
        assert!(!slot.boost_if_epoch_with(0, false, mock_set));
        assert!(!slot.is_boosted());
        assert_eq!(calls.load(Relaxed), 0);

        // Begin recording (epoch 1, odd): external boost succeeds once and is idempotent.
        let ep1 = slot.begin_recording();
        assert_eq!(ep1, 1);
        let packed = pack_owner(3, ep1);
        assert_eq!(unpack_owner(packed), Some((3, 1)));
        assert_eq!(unpack_owner(0), None);
        assert!(slot.boost_if_epoch_with(ep1, false, mock_set));
        assert!(slot.is_boosted());
        assert_eq!(level.load(Relaxed), 1);
        assert_eq!(calls.load(Relaxed), 1);
        // Redundant boost does not repeat the OS call.
        assert!(!slot.boost_if_epoch_with(ep1, true, mock_set));
        assert_eq!(calls.load(Relaxed), 1);

        // End recording (epoch 2, even): restore drops priority back to NORMAL.
        slot.end_recording();
        assert!(slot.ensure_normal_with(mock_set));
        assert!(!slot.is_boosted());
        assert_eq!(level.load(Relaxed), 0);
        assert_eq!(calls.load(Relaxed), 2);
        // Second restore is a lock-free no-op.
        assert!(!slot.ensure_normal_with(mock_set));
        assert_eq!(calls.load(Relaxed), 2);

        // Start a second recording (epoch 3): stale epoch 1 boost is ignored.
        let ep3 = slot.begin_recording();
        assert_eq!(ep3, 3);
        assert!(!slot.boost_if_epoch_with(ep1, false, mock_set));
        assert!(!slot.is_boosted());
        assert_eq!(calls.load(Relaxed), 2);

        // Missing handle rejects non-self external boost, but still allows self boost.
        held(&slot.ctrl).handle = 0;
        assert!(!slot.boost_if_epoch_with(ep3, false, mock_set));
        assert!(!slot.is_boosted());
        assert!(slot.boost_if_epoch_with(ep3, true, mock_set));
        assert!(slot.is_boosted());
        slot.end_recording();
        assert!(slot.ensure_normal_with(mock_set));
        assert_eq!(level.load(Relaxed), 0);
    }

    #[test]
    fn worker_priority_restore_falls_back_to_the_current_thread() {
        let slot = WorkerSlot::new();
        held(&slot.ctrl).handle = 0x1234;
        let ep = slot.begin_recording();
        assert!(slot.boost_if_epoch_with(ep, false, |_, _, _| true));
        slot.end_recording();

        let mut calls = Vec::new();
        assert!(slot.ensure_normal_with(|handle, is_self, above| {
            calls.push((handle, is_self, above));
            handle == 0 && is_self
        }));
        assert_eq!(calls, [(0x1234, true, false), (0, true, false)]);
        assert!(!slot.is_boosted());
        assert!(!held(&slot.ctrl).boosted);
    }

    #[test]
    fn worker_priority_restore_bounds_failed_attempts_and_can_recover() {
        for handle in [0, 0x1234] {
            let slot = WorkerSlot::new();
            held(&slot.ctrl).handle = handle;
            let ep = slot.begin_recording();
            assert!(slot.boost_if_epoch_with(ep, true, |_, _, _| true));
            slot.end_recording();

            let mut calls = 0;
            assert!(!slot.ensure_normal_with(|_, _, _| {
                calls += 1;
                assert!(calls <= 2);
                false
            }));
            assert_eq!(calls, if handle == 0 { 1 } else { 2 });
            assert!(slot.is_boosted());
            assert!(held(&slot.ctrl).boosted);
            assert!(slot.ensure_normal_with(|_, _, _| true));
            assert!(!slot.is_boosted());
        }
    }

    #[test]
    fn worker_priority_inheritance_never_stays_stuck_boosted_under_concurrent_finish() {
        use std::sync::atomic::AtomicI32;

        struct StopBooster<'a>(&'a AtomicBool);
        impl Drop for StopBooster<'_> {
            fn drop(&mut self) {
                self.0.store(true, Release);
            }
        }

        let slot = WorkerSlot::new();
        held(&slot.ctrl).handle = 0x5678;
        let level = AtomicI32::new(0);
        let mock_set = |_handle: usize, _is_self: bool, above: bool| {
            level.store(i32::from(above), Release);
            true
        };
        let owner = AtomicU64::new(0);
        let done = AtomicBool::new(false);

        std::thread::scope(|scope| {
            let booster = scope.spawn(|| {
                while !done.load(Acquire) {
                    if let Some((_, ep)) = unpack_owner(owner.load(Acquire)) {
                        slot.boost_if_epoch_with(ep, false, mock_set);
                    }
                    std::hint::spin_loop();
                }
            });
            // Drop before scope joins the booster, including on assertion panic.
            let stop = StopBooster(&done);
            for _ in 0..4_000 {
                let ep = slot.begin_recording();
                owner.store(pack_owner(0, ep), Release);
                std::hint::spin_loop();
                owner.store(0, Release);
                slot.end_recording();
                slot.ensure_normal_with(mock_set);
                // A stale booster can transiently publish true before rejecting
                // this epoch. Inspect only the state committed under ctrl.
                let ctrl = held(&slot.ctrl);
                assert!(!ctrl.boosted);
                assert!(!slot.is_boosted());
                assert_eq!(level.load(Acquire), 0);
            }
            drop(stop);
            booster.join().unwrap();
        });
        assert!(!slot.is_boosted());
        assert_eq!(level.load(Acquire), 0);
    }
}

#[cfg(test)]
mod pick_tests {
    use super::*;

    fn rec(words: u64, required: bool) -> Arc<Recording> {
        let r = Arc::new(Recording::new(0));
        r.handed_words.store(words, Relaxed);
        r.required.store(required, Release);
        r
    }

    #[test]
    fn required_recording_is_taken_first_and_the_largest_of_them() {
        let small = rec(100, false);
        let req_small = rec(200, true);
        let req_big = rec(900, true);
        let mut ready: VecDeque<Arc<Recording>> = [small.clone(), req_small.clone(), req_big.clone()].into();
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &req_big));
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &req_small));
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &small));
        assert!(ready.is_empty());
    }

    #[test]
    fn early_large_takes_a_large_recording_behind_small_ones_then_the_front() {
        // FRONT_TURN is global: start from a known state.
        FRONT_TURN.store(false, Relaxed);
        let small1 = rec(100, false);
        let small2 = rec(120, false);
        let large = rec(2000, false);
        let mut ready: VecDeque<Arc<Recording>> = [small1.clone(), small2.clone(), large.clone()].into();
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &large));
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &small1));
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &small2));
    }

    #[test]
    fn a_required_front_is_never_passed_over() {
        FRONT_TURN.store(false, Relaxed);
        let front = rec(100, true);
        let large = rec(4000, false);
        let mut ready: VecDeque<Arc<Recording>> = [front.clone(), large.clone()].into();
        let picked = pick_ready(&mut ready).unwrap();
        assert!(Arc::ptr_eq(&picked, &front));
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    #[test]
    fn tail_boost_defaults_on_only_in_demand_mode() {
        for value in [None, Some("1"), Some("on"), Some("garbage")] {
            assert!(TailBoost::requested(value, PriorityMode::Demand));
            assert!(!TailBoost::requested(value, PriorityMode::Normal));
        }
        for value in [Some("0"), Some("off"), Some("false"), Some("no")] {
            assert!(!TailBoost::requested(value, PriorityMode::Demand));
        }
    }

    #[test]
    fn tail_boost_raises_the_required_worker_once_and_lowers_it_after_finish() {
        let tail: &'static TailBoost = Box::leak(Box::new(TailBoost::default()));
        let slots = [WorkerSlot::new()];
        let rec = Arc::new(Recording::new(0));
        rec.required.store(true, Release);
        let token = pack_owner(0, 1); // epoch 1 (odd: translating)
        rec.owner.store(token, Release);
        {
            let mut ctrl = held(&slots[0].ctrl);
            ctrl.handle = 0x1234;
            ctrl.boosted = true;
            ctrl.tail = None;
        }
        slots[0].boosted.store(true, Release);
        slots[0].epoch.store(1, SeqCst);
        // A writer excludes new upgrades.
        {
            let _writer = tail.writer();
            assert!(!tail.timed_out(&rec, token, &slots, |_, up| up));
        }
        // Not required: no +2.
        rec.required.store(false, Release);
        assert!(!tail.timed_out(&rec, token, &slots, |_, up| up));
        rec.required.store(true, Release);
        // The first timeout grants +2, a second does not.
        assert!(tail.timed_out(&rec, token, &slots, |_, up| up));
        assert_eq!(tail.owner.load(Acquire), token);
        assert!(tail.writer_needs_highest());
        assert!(held(&slots[0].ctrl).tail.is_some());
        assert!(!tail.timed_out(&rec, token, &slots, |_, up| up));
        // Finish lowers +2 to +1 and releases the permit.
        let mut lowered = false;
        tail.finish(
            &slots[0],
            token,
            |_, up| {
                assert!(!up);
                lowered = true;
                true
            },
            || false,
        );
        assert!(lowered);
        assert_eq!(tail.owner.load(Acquire), 0);
        assert!(held(&slots[0].ctrl).tail.is_none());
    }
}
