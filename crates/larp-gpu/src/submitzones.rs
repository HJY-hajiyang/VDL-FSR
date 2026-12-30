//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
}

/// Per-stage time of the submit path, in microseconds (`LARP_SUBMIT_PROFILE=1`,
/// off by default: the five-second report is diagnostics only). The innermost
/// place counts.
pub(crate) const PLACES: usize = Place::FrameWait as usize + 1;
static STAGE_US: [AtomicU64; PLACES] = [const { AtomicU64::new(0) }; PLACES];

pub(crate) fn profile_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let env = matches!(
            std::env::var("LARP_SUBMIT_PROFILE").ok().as_deref().map(str::trim),
            Some("1" | "on" | "ON" | "true" | "TRUE" | "yes")
        );
        // A marker file in the layer's data folder (`%APPDATA%\app.skuza.vodka\
        // larp-profile.on`) turns the report on too, so a launcher started
        // without the variable (a shortcut, a single running instance) still
        // profiles. Delete the file to turn it off again.
        let marker = std::env::var_os("APPDATA")
            .map(|dir| std::path::PathBuf::from(dir).join("app.skuza.vodka").join("larp-profile.on").is_file())
            .unwrap_or(false);
        env || marker
    })
}

struct Current {
    place: Place,
    since: Instant,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

fn account() {
    CURRENT.with(|c| {
        if let Some(cur) = c.borrow_mut().take() {
            let us = cur.since.elapsed().as_micros() as u64;
            STAGE_US[cur.place as usize].fetch_add(us, Ordering::Relaxed);
            CAPTURE.with(|cap| {
                if let Some(cap) = cap.borrow_mut().as_mut() {
                    cap.places[cur.place as usize] += us;
                }
            });
        }
    });
}

/// Per-thread breakdown of one submission's preparation, started by
/// [`capture_begin`] and logged by [`capture_end`] when it took 20 ms or more.
struct Capture {
    places: [u64; PLACES],
    timed: [u64; TIMED],
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// The names of the places, by `Place` value.
const PLACE_NAMES: [&str; PLACES] = [
    "lock",
    "plan",
    "blocked",
    "sweep",
    "begin",
    "ask_once",
    "steps",
    "preludes",
    "flush",
    "snapshots",
    "pieces_send",
    "texture_send",
    "small_send",
    "card_before",
    "execute",
    "after",
    "sync",
    "title_queue",
    "join",
    "most",
    "land",
    "release",
    "present",
    "signal",
    "wait",
    "frame_wait",
];

/// Starts a per-thread capture of the submit stages and timed parts
/// (`LARP_SUBMIT_PROFILE`), for [`capture_end`].
pub(crate) fn capture_begin() {
    if !profile_on() {
        return;
    }
    account();
    CAPTURE.with(|cap| {
        *cap.borrow_mut() = Some(Capture {
            places: [0; PLACES],
            timed: [0; TIMED],
        });
    });
}

/// Ends the capture started by [`capture_begin`] and logs its breakdown when
/// the preparation took `prep_us` (20 ms or more): which stage and which part
/// of the preparation took the time.
pub(crate) fn capture_end(prep_us: u64) {
    if !profile_on() {
        return;
    }
    account();
    let cap = CAPTURE.with(|cap| cap.borrow_mut().take());
    let Some(cap) = cap else { return };
    if prep_us < 20_000 {
        return;
    }
    let places: Vec<String> = PLACE_NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| cap.places[*i] != 0)
        .map(|(i, name)| format!("{name} {:.1}", cap.places[i] as f64 / 1e3))
        .collect();
    let timed: Vec<String> = TIMED_NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| cap.timed[*i] != 0)
        .map(|(i, name)| format!("{name} {:.1}", cap.timed[i] as f64 / 1e3))
        .collect();
    tracing::info!(
        prep_ms = format_args!("{:.1}", prep_us as f64 / 1e3),
        "submission preparation over 20 ms (ms): stages: {}; parts: {}",
        if places.is_empty() { "none".to_string() } else { places.join(", ") },
        if timed.is_empty() { "none".to_string() } else { timed.join(", ") },
    );
}

fn begin(place: Place) {
    if !profile_on() {
        return;
    }
    account();
    CURRENT.with(|c| *c.borrow_mut() = Some(Current { place, since: Instant::now() }));
}

/// Named parts of the submission measured with [`timed`].
pub(crate) const T_OWNED_SENDS: usize = 0;
pub(crate) const T_COPY_SEND: usize = 1;
pub(crate) const T_READBACK_UP: usize = 2;
pub(crate) const T_HEAP_SEND: usize = 3;
pub(crate) const T_HEAP_CUT: usize = 4;
pub(crate) const T_SIGNAL_COPIES: usize = 5;
pub(crate) const T_SPARSE_SEND: usize = 6;
pub(crate) const T_POOLHEAP_SEND: usize = 7;
pub(crate) const T_FLUSH_ZEROS: usize = 8;
pub(crate) const T_TEXTURE_SEND: usize = 9;
pub(crate) const T_SMALL_SEND: usize = 10;
pub(crate) const T_HEAP_SEND_EARLY: usize = 11;
pub(crate) const T_SPARSE_CHECK: usize = 12;
pub(crate) const T_HEAP_COPY: usize = 13;
pub(crate) const T_FEED_FLUSH: usize = 14;
pub(crate) const T_FEED_TAKE: usize = 15;
pub(crate) const T_FEED_COALESCE: usize = 16;
pub(crate) const T_FEED_WRITERS: usize = 17;
pub(crate) const T_SCATTER_PLAN: usize = 18;
pub(crate) const T_SCATTER_ACQUIRE: usize = 19;
pub(crate) const T_SCATTER_RECORD: usize = 20;
pub(crate) const T_COPY_PREPARE: usize = 21;
pub(crate) const T_COPY_RECORD: usize = 22;
pub(crate) const T_TEX_MIPS: usize = 23;
pub(crate) const T_TEX_DRAIN: usize = 24;
pub(crate) const T_TEX_DUE: usize = 25;
pub(crate) const T_TEX_LINGER: usize = 26;
pub(crate) const T_FEED_PARTITION: usize = 27;
pub(crate) const T_FEED_BLOCKS: usize = 28;
pub(crate) const T_FEED_ASSEMBLE: usize = 29;
pub(crate) const T_PRELUDE_FILLS: usize = 30;
pub(crate) const T_PRELUDE_FLUSH: usize = 31;
pub(crate) const T_PRELUDE_FOLD: usize = 32;
pub(crate) const T_TEX_TAKE: usize = 33;
pub(crate) const T_TEX_QUEUE: usize = 34;
pub(crate) const T_TEX_LIST: usize = 35;
pub(crate) const T_TEX_RECORD: usize = 36;
pub(crate) const T_TEX_RETIRE: usize = 37;
pub(crate) const T_TEX_REMAKE: usize = 38;
const TIMED: usize = 39;
static TIMED_US: [AtomicU64; TIMED] = [const { AtomicU64::new(0) }; TIMED];
const TIMED_NAMES: [&str; TIMED] = [
    "owned_sends",
    "copy_send",
    "readback_up",
    "heap_send",
    "heap_cut",
    "signal_copies",
    "sparse_send",
    "poolheap_send",
    "slab_zeros",
    "texture_send",
    "small_send",
    "heap_send_early",
    "sparse_check",
    "heap_copy",
    "feed_flush",
    "feed_take",
    "feed_coalesce",
    "feed_writers",
    "scatter_plan",
    "scatter_acquire",
    "scatter_record",
    "copy_prepare",
    "copy_record",
    "tex_mips",
    "tex_drain",
    "tex_due",
    "tex_linger",
    "feed_partition",
    "feed_blocks",
    "feed_assemble",
    "prelude_fills",
    "prelude_flush",
    "prelude_fold",
    "tex_take",
    "tex_queue",
    "tex_list",
    "tex_record",
    "tex_retire",
    "tex_remake",
];
static HEAP_COPIES: AtomicU64 = AtomicU64::new(0);
static HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
/// Fed-heap drains since the last report: compute scatter calls and the
/// copies they carried; copy-queue fallback calls and their copies.
static SCATTER_CALLS: AtomicU64 = AtomicU64::new(0);
static SCATTER_COPIES: AtomicU64 = AtomicU64::new(0);
static FALLBACK_CALLS: AtomicU64 = AtomicU64::new(0);
static FALLBACK_COPIES: AtomicU64 = AtomicU64::new(0);

/// Counts a fed-heap drain sent by the compute scatter.
pub(crate) fn note_scatter(copies: usize) {
    if profile_on() {
        SCATTER_CALLS.fetch_add(1, Ordering::Relaxed);
        SCATTER_COPIES.fetch_add(copies as u64, Ordering::Relaxed);
    }
}

/// Counts a fed-heap drain sent to the copy queue instead of the scatter.
pub(crate) fn note_heap_copy_send(copies: usize) {
    if profile_on() {
        FALLBACK_CALLS.fetch_add(1, Ordering::Relaxed);
        FALLBACK_COPIES.fetch_add(copies as u64, Ordering::Relaxed);
    }
}
/// Fed-heap small-write coalescing since the last report: small writes taken,
/// blocks they were coalesced into, and the blocks' bytes.
static FEED_WRITES: AtomicU64 = AtomicU64::new(0);
static FEED_WRITE_BYTES: AtomicU64 = AtomicU64::new(0);
static FEED_BLOCKS: AtomicU64 = AtomicU64::new(0);
static FEED_BLOCK_BYTES: AtomicU64 = AtomicU64::new(0);

/// Counts the fed-heap copies a drain hands to its callback.
pub(crate) fn note_heap(copies: usize, bytes: u64) {
    if profile_on() {
        HEAP_COPIES.fetch_add(copies as u64, Ordering::Relaxed);
        HEAP_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// Counts one submit-side small-write coalescing pass: `writes` small writes
/// of `write_bytes` bytes into `blocks` coalesced blocks of `block_bytes`
/// bytes (the difference is bridged gaps).
pub(crate) fn note_feed(writes: usize, write_bytes: u64, blocks: usize, block_bytes: u64) {
    if profile_on() {
        FEED_WRITES.fetch_add(writes as u64, Ordering::Relaxed);
        FEED_WRITE_BYTES.fetch_add(write_bytes, Ordering::Relaxed);
        FEED_BLOCKS.fetch_add(blocks as u64, Ordering::Relaxed);
        FEED_BLOCK_BYTES.fetch_add(block_bytes, Ordering::Relaxed);
    }
}

/// Times `f` into a named part of the submission (`LARP_SUBMIT_PROFILE`).
pub(crate) fn timed<R>(slot: usize, f: impl FnOnce() -> R) -> R {
    if !profile_on() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let us = t.elapsed().as_micros() as u64;
    TIMED_US[slot].fetch_add(us, Ordering::Relaxed);
    CAPTURE.with(|cap| {
        if let Some(cap) = cap.borrow_mut().as_mut() {
            cap.timed[slot] += us;
        }
    });
    r
}

/// Logs the submit stages per frame since the last call, and clears them.
pub(crate) fn report(frames: f64) {
    if !profile_on() || frames <= 0.0 {
        return;
    }
    const NAMED: [(Place, &str); PLACES] = [
        (Place::Lock, "lock"),
        (Place::Plan, "plan"),
        (Place::Blocked, "blocked"),
        (Place::Sweep, "sweep"),
        (Place::Begin, "begin"),
        (Place::AskOnce, "ask_once"),
        (Place::Steps, "steps"),
        (Place::Preludes, "preludes"),
        (Place::Flush, "flush"),
        (Place::Snapshots, "snapshots"),
        (Place::PiecesSend, "pieces_send"),
        (Place::TextureSend, "texture_send"),
        (Place::SmallSend, "small_send"),
        (Place::CardBefore, "card_before"),
        (Place::Execute, "execute"),
        (Place::After, "after"),
        (Place::Sync, "sync"),
        (Place::Queue, "title_queue"),
        (Place::Join, "join"),
        (Place::Most, "most"),
        (Place::Land, "land"),
        (Place::Release, "release"),
        (Place::Present, "present"),
        (Place::Signal, "signal"),
        (Place::Wait, "wait"),
        (Place::FrameWait, "frame_wait"),
    ];
    let mut parts = Vec::new();
    let mut total = 0u64;
    for (place, name) in NAMED {
        let us = STAGE_US[place as usize].swap(0, Ordering::Relaxed);
        if us == 0 {
            continue;
        }
        total += us;
        parts.push(format!("{name} {:.2}", us as f64 / 1e3 / frames));
    }
    let mut named = Vec::new();
    let mut named_total = 0u64;
    for (i, name) in TIMED_NAMES.iter().enumerate() {
        let us = TIMED_US[i].swap(0, Ordering::Relaxed);
        if us == 0 {
            continue;
        }
        named_total += us;
        named.push(format!("{name} {:.2}", us as f64 / 1e3 / frames));
    }
    if parts.is_empty() && named.is_empty() {
        return;
    }
    if !parts.is_empty() {
        tracing::info!(
            "submit stages per frame (ms): total {:.2}; {}",
            total as f64 / 1e3 / frames,
            parts.join(", ")
        );
    }
    let heap_copies = HEAP_COPIES.swap(0, Ordering::Relaxed);
    let heap_bytes = HEAP_BYTES.swap(0, Ordering::Relaxed);
    let feed_writes = FEED_WRITES.swap(0, Ordering::Relaxed);
    let feed_write_bytes = FEED_WRITE_BYTES.swap(0, Ordering::Relaxed);
    let feed_blocks = FEED_BLOCKS.swap(0, Ordering::Relaxed);
    let feed_block_bytes = FEED_BLOCK_BYTES.swap(0, Ordering::Relaxed);
    let scatter_calls = SCATTER_CALLS.swap(0, Ordering::Relaxed);
    let scatter_copies = SCATTER_COPIES.swap(0, Ordering::Relaxed);
    let fallback_calls = FALLBACK_CALLS.swap(0, Ordering::Relaxed);
    let fallback_copies = FALLBACK_COPIES.swap(0, Ordering::Relaxed);
    if !named.is_empty() {
        tracing::info!(
            "submit parts per frame (ms): total {:.2}; {}; heap: {:.0} copies {:.2} MB; scatter: {:.1} calls {:.0} copies, copy queue: {:.1} calls {:.0} copies; feed small: {:.0} writes {:.2} MB -> {:.0} blocks {:.2} MB",
            named_total as f64 / 1e3 / frames,
            named.join(", "),
            heap_copies as f64 / frames,
            heap_bytes as f64 / 1e6 / frames,
            scatter_calls as f64 / frames,
            scatter_copies as f64 / frames,
            fallback_calls as f64 / frames,
            fallback_copies as f64 / frames,
            feed_writes as f64 / frames,
            feed_write_bytes as f64 / 1e6 / frames,
            feed_blocks as f64 / frames,
            feed_block_bytes as f64 / 1e6 / frames,
        );
    }
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    outer_place: Option<Place>,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    let outer_place = if profile_on() {
        CURRENT.with(|c| {
            let mut c = c.borrow_mut();
            if let Some(cur) = c.take() {
                STAGE_US[cur.place as usize].fetch_add(cur.since.elapsed().as_micros() as u64, Ordering::Relaxed);
                Some(cur.place)
            } else {
                None
            }
        })
    } else {
        None
    };
    if profile_on() {
        CURRENT.with(|c| *c.borrow_mut() = Some(Current { place, since: Instant::now() }));
    }
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, outer_place };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer, outer_place }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    if profile_on() {
        account();
        CURRENT.with(|c| *c.borrow_mut() = Some(Current { place: Place::Lock, since: Instant::now() }));
    }
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, outer_place: None };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer, outer_place: None }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if profile_on() {
            account();
            if let Some(place) = self.outer_place.take() {
                CURRENT.with(|c| *c.borrow_mut() = Some(Current { place, since: Instant::now() }));
            }
        }
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    begin(place);
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
