//! Gives memory back to Windows when it is short of RAM or the card is past
//! its budget: the driver's own transient/cached allocations
//! (`IDXGIDevice3::Trim`) and, on critical RAM pressure, the process working
//! set.
//!
//! Both are rate-limited: they cost time and may force later allocations to
//! be made again, so doing them every frame would lower performance. The
//! triggers are the same pressure signals as `crate::heaps`/`crate::cardmem`
//! (`low_ram`, `avail_memory_headroom`, a card over its budget), plus once
//! after the startup pipeline phase. `LARP_MEM_TRIM=0` turns all of it off.

use std::ffi::OsStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::IDXGIDevice3;

/// A driver trim at most this often while pressure continues.
const DRIVER_EVERY_MS: u64 = 30_000;
/// A working-set trim at most this often while RAM is critically low.
const WORKING_SET_EVERY_MS: u64 = 60_000;
/// `AtomicU64` value before the first trim of a kind.
const NEVER: u64 = u64::MAX;

static LAST_DRIVER_MS: AtomicU64 = AtomicU64::new(NEVER);
static LAST_WORKING_SET_MS: AtomicU64 = AtomicU64::new(NEVER);

fn enabled_from(value: Option<&OsStr>) -> bool {
    !value.is_some_and(|v| {
        matches!(
            v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled_from(std::env::var_os("LARP_MEM_TRIM").as_deref()))
}

/// Claims a rate-limited event at `now` (`host::now_ms`): true once, then
/// again only after `every_ms`. `NEVER` always lets the first one through.
fn claim(slot: &AtomicU64, now: u64, every_ms: u64) -> bool {
    loop {
        let last = slot.load(Ordering::Relaxed);
        if last != NEVER && now < last.saturating_add(every_ms) {
            return false;
        }
        if slot
            .compare_exchange_weak(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return true;
        }
    }
}

/// Asks DXGI to release the driver's cached allocations back to Windows.
fn trim_driver() -> bool {
    let Some(host) = crate::host::host() else { return false };
    let Ok(dxgi) = host.device.cast::<IDXGIDevice3>() else { return false };
    // SAFETY: a live device supporting the interface; Trim has no arguments
    // and can be called while work is queued.
    unsafe { dxgi.Trim() };
    true
}

/// Empties the process working set (`SetProcessWorkingSetSize(-1, -1)`):
/// only for critical physical-memory pressure, since it pages our own
/// resident memory out and can cause stutter if done during play.
fn trim_working_set() -> bool {
    // SAFETY: GetCurrentProcess is a pseudo handle; -1 sizes empty the set.
    let ok = unsafe {
        windows_sys::Win32::System::Threading::SetProcessWorkingSetSize(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
        )
    };
    ok != 0
}

/// Called from the per-second sweep with the current pressure signals.
pub(crate) fn maybe_trim(ram_pressure: bool, card_pressure: bool) {
    if !enabled() || (!ram_pressure && !card_pressure) {
        return;
    }
    let now = crate::host::now_ms();
    if claim(&LAST_DRIVER_MS, now, DRIVER_EVERY_MS) && trim_driver() {
        tracing::info!(
            ram_pressure,
            card_pressure,
            "memory: driver memory trimmed (IDXGIDevice3::Trim)"
        );
    }
    // Only critical RAM pressure trims the working set. `low_ram` is the
    // stronger signal checked by heaps::ram_pressure.
    if ram_pressure && crate::heaps::low_ram() && claim(&LAST_WORKING_SET_MS, now, WORKING_SET_EVERY_MS)
        && trim_working_set()
    {
        tracing::info!("memory: process working set trimmed under low physical RAM");
    }
}

/// Once after the startup pipeline queue drains: give back the driver's
/// transient compile allocations while the game settles into play.
pub(crate) fn after_startup() {
    if !enabled() {
        return;
    }
    let now = crate::host::now_ms();
    if claim(&LAST_DRIVER_MS, now, DRIVER_EVERY_MS) && trim_driver() {
        tracing::info!("memory: driver memory trimmed after startup pipelines");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_or_off_disables_the_trim() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some(OsStr::new("1"))));
        for value in ["0", "off", "OFF", "false", " no "] {
            assert!(!enabled_from(Some(OsStr::new(value))), "{value:?}");
        }
    }

    #[test]
    fn a_trim_is_rate_limited_and_the_first_one_goes_through() {
        let slot = AtomicU64::new(NEVER);
        assert!(claim(&slot, 1_000, 30_000), "first claim");
        assert!(!claim(&slot, 1_001, 30_000), "too soon");
        assert!(!claim(&slot, 30_999, 30_000), "one millisecond too soon");
        assert!(claim(&slot, 31_000, 30_000), "after the interval");
        assert!(claim(&slot, 61_000, 30_000));
    }
}
