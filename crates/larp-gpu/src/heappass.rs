//! Helpers for the heap buffer views pass (`crate::draw`'s `heap_buffers`).
//!
//! The pass runs once a frame under one lock, and every other thread that
//! records a draw with a shader that picks buffers from the heap by index
//! waits for it. When the title writes thousands of buffer views at once
//! (a weapon raised: its model and the arms'), the pass makes each of them
//! in turn, about 0.35 ms apiece: 2,522 of them held every translating
//! thread for a second in one capture.
//!
//! [`premake`] makes the named slots ahead of the pass's own loop on a few
//! threads of ours that stay (a thread that makes views keeps state of its
//! own that is never let go, `crate::descriptor::stage`'s `MINE`, so the
//! threads are made once), with the pass's thread taking its share. The
//! pass's loop then finds them made. It changes nothing the pass decides:
//! the same slots are made the same way, before the loop rather than in
//! it, and the pass still publishes its frame only after its own loop.
//!
//! `LARP_HEAP_PASS_HELPERS=0` turns it off; a number sets the threads.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Below this many named slots the pass makes them itself.
pub(crate) const MIN_SLOTS: usize = 64;
/// Slots a thread takes at a time. Four: a burst of thousands splits evenly
/// over twelve threads, and the tail after the last claim is short.
const CHUNK: usize = 4;

/// A premade slot's answer for the pass's own loop: what
/// `crate::descriptor::host::buffer_copy_watched` gives for the slot's view —
/// the copy it reads and the title memory whose host copies decide it.
/// `None` where the slot names no view of ours (or no copy of one).
pub(crate) type Made = Option<(Option<((crate::shadow::Found, u64, u64), (u64, u64))>, (u64, u64))>;

/// The answers of a job's slots, one cell each: written by the worker that
/// claimed the chunk, read by the pass once every slot is made.
pub(crate) struct MadeSlots {
    cells: Box<[std::cell::UnsafeCell<Made>]>,
}

// SAFETY: chunks of a job do not overlap, so a cell is written by one worker
// only; `premake` returns the answers after `Job::done` reached the slots'
// count with AcqRel ordering, which puts every write before any read of a
// cell.
unsafe impl Sync for MadeSlots {}
unsafe impl Send for MadeSlots {}

impl MadeSlots {
    fn new(len: usize) -> Self {
        Self { cells: (0..len).map(|_| std::cell::UnsafeCell::new(None)).collect() }
    }

    /// The answer written for the slot at `at`: only after [`premake`]
    /// returned.
    pub(crate) fn at(&self, at: usize) -> &Made {
        // SAFETY: see the impl's: every cell is written by then.
        unsafe { &*self.cells[at].get() }
    }

    /// Writes the answer of the slot at `at`.
    ///
    /// SAFETY: the caller claimed the chunk holding `at`.
    unsafe fn put(&self, at: usize, made: Made) {
        // SAFETY: the caller claimed the chunk holding `at`; no other worker
        // writes this cell.
        unsafe { *self.cells[at].get() = made };
    }
}

/// One pass's slots to make, for the helpers and the pass's thread.
struct Job {
    /// `*const crate::descriptor::Heap`, live until [`premake`] returns.
    heap: usize,
    /// `*const crate::descriptor::host::HostHeap`, as long.
    host: usize,
    slots: Box<[u32]>,
    /// Each slot's answer, for the pass's own loop.
    out: Arc<MadeSlots>,
    /// The next slot not yet taken.
    next: AtomicUsize,
    /// Slots made (or passed over): the job is over at `slots.len()`.
    done: AtomicUsize,
}

impl Job {
    /// Takes chunks and makes their slots until none is left.
    fn work(&self) {
        // SAFETY: `premake` keeps both alive until `done` reaches the
        // slots' count, and a chunk is taken only below it.
        let (heap, host) = unsafe {
            (
                &*(self.heap as *const crate::descriptor::Heap),
                &*(self.host as *const crate::descriptor::host::HostHeap),
            )
        };
        loop {
            let start = self.next.fetch_add(CHUNK, Ordering::AcqRel);
            if start >= self.slots.len() {
                return;
            }
            let end = (start + CHUNK).min(self.slots.len());
            for (at, &index) in self.slots[start..end].iter().enumerate() {
                // The view the slot's record names, and the host copy the
                // pass's loop would look up for it: the loop then reads the
                // answer instead of looking the slot up again, which at a
                // scene load's burst (92,000 slots) was half of the pass.
                let made = heap
                    .handle(index)
                    .and_then(|handle| host.mirror(index, handle, true))
                    .and_then(|view| crate::descriptor::host::buffer_copy_watched(&view));
                // SAFETY: this worker claimed this chunk; its cells are its own.
                unsafe { self.out.put(start + at, made) };
            }
            if self.done.fetch_add(end - start, Ordering::AcqRel) + (end - start) == self.slots.len() {
                let pool = pool();
                let _g = pool.lock.lock().unwrap_or_else(|e| e.into_inner());
                pool.finished.notify_all();
            }
        }
    }
}

struct Pool {
    lock: Mutex<Option<Arc<Job>>>,
    /// A job was put up.
    posted: Condvar,
    /// A job's last slot was made.
    finished: Condvar,
    threads: usize,
}

fn helpers() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let asked = std::env::var("LARP_HEAP_PASS_HELPERS").ok();
        match asked.as_deref().map(str::trim) {
            Some("0" | "off" | "false" | "no") => 0,
            Some(n) if n.parse::<usize>().is_ok() => n.parse::<usize>().unwrap_or(0).min(16),
            _ => {
                let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
                // Every translating thread waits on the pass while it runs, so
                // the helpers may take the cores they leave: a scene load's
                // pass was 530 ms with six of them (a 16-thread machine).
                cpus.saturating_sub(4).clamp(4, 12)
            }
        }
    })
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads = helpers();
        tracing::info!(threads, "heap buffer views pass: helper threads (LARP_HEAP_PASS_HELPERS)");
        Pool { lock: Mutex::new(None), posted: Condvar::new(), finished: Condvar::new(), threads }
    })
}

fn start_helpers() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        for n in 0..pool().threads {
            let spawned = std::thread::Builder::new().name(format!("heap pass helper {n}")).spawn(|| {
                larp_tracy::thread_name("heap pass helper");
                crate::host::disable_thread_power_throttling();
                let pool = pool();
                loop {
                    let job = {
                        let mut g = pool.lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(job) = g.as_ref()
                                && job.next.load(Ordering::Acquire) < job.slots.len()
                            {
                                break job.clone();
                            }
                            g = pool.posted.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let _zone = larp_tracy::zone!("heap pass helper: make slots");
                    job.work();
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "heap buffer views pass: a helper thread could not start");
            }
        }
    });
}

/// Makes the buffer views of `slots` of `host` (the host side of `heap`)
/// on the helpers and this thread, and returns once all are made: their
/// answers ([`MadeSlots`]) for the pass's own loop, which reads them instead
/// of looking every slot up again. `None` where the pass should make them
/// itself (too few slots, or no helpers).
pub(crate) fn premake(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
    slots: &[u32],
) -> Option<Arc<MadeSlots>> {
    if slots.len() < MIN_SLOTS || helpers() == 0 {
        return None;
    }
    let _zone = larp_tracy::zone!("draw: heap pass premake", "{} slots", slots.len());
    start_helpers();
    let pool = pool();
    let out = Arc::new(MadeSlots::new(slots.len()));
    let job = Arc::new(Job {
        heap: std::ptr::from_ref(heap) as usize,
        host: std::ptr::from_ref(host) as usize,
        slots: slots.into(),
        out: out.clone(),
        next: AtomicUsize::new(0),
        done: AtomicUsize::new(0),
    });
    {
        let mut g = pool.lock.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(job.clone());
        pool.posted.notify_all();
    }
    job.work();
    let mut g = pool.lock.lock().unwrap_or_else(|e| e.into_inner());
    while job.done.load(Ordering::Acquire) < job.slots.len() {
        g = pool.finished.wait_timeout(g, std::time::Duration::from_millis(2)).unwrap_or_else(|e| e.into_inner()).0;
    }
    // Taken down under the lock: a helper looking for work sees none.
    *g = None;
    Some(out)
}
