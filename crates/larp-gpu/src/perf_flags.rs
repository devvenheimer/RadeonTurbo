//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Boolean optimizations default to ON except for recording priority.
//! Set `<FLAG>=0` or `<FLAG>=off` to disable for A/B testing.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set LARP_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

#[inline]
pub(crate) fn opt_mip_copies() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_MIP_COPIES", "keep streamed mip textures readable by copies")
}

#[inline]
pub(crate) fn opt_mip_make() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_MIP_MAKE", "place queued mip textures on texture workers")
}

pub(crate) fn opt_mip_pressure() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_MIP_PRESSURE", "streaming pressure hysteresis and mip cache admission")
}

// 0 / off restores the original shared FIFO with every worker eligible.
// LARP_OPT_MIP_MAKE still controls whether hints are offered at all.
pub(crate) fn mip_make_workers() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let limit = mip_limit(std::env::var("LARP_MIP_MAKE_WORKERS").ok().as_deref());
        tracing::info!(limit, "perf: background mip workers (LARP_MIP_MAKE_WORKERS, 0 = all)");
        limit
    })
}

fn mip_limit(value: Option<&str>) -> usize {
    if flag_on(value.map(std::ffi::OsStr::new)) {
        bounded(value, 1, 4, 1)
    } else {
        0
    }
}

#[inline]
pub(crate) fn opt_mip_buffers() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_MIP_BUFFERS", "batch mip upload buffer holds")
}

#[inline]
pub(crate) fn opt_prepare() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_PREPARE", "index mip textures and planned fill waits")
}

#[inline]
pub(crate) fn upload_overlap() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_OVERLAP", "early upload batches and contiguous heap runs")
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// `LARP_OPT_RELEASED_SLOTS`: host slots that still show the host copy of a
/// texture the title released are made null every 2 s
/// (`crate::descriptor::released`). On unless set to 0, as the fix it comes
/// from (`larp-amd` `88c323f`) had no switch.
#[inline]
pub(crate) fn opt_released_slots() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_RELEASED_SLOTS", "host slots of released textures made null")
}

/// A split or repeated execution still owns each detached host list once.
pub(crate) fn unique_late_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LATE_UNIQUE", "count retained host lists once per flight")
}

pub(crate) fn fast_direct() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_HEAP_DIRECT_FAST", "inline mapped heap writes and reuse stripe stamps")
}

pub(crate) fn fast_relay() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_RELAY_FAST", "shorten relay line critical sections")
}

pub(crate) fn direct_epoch_stores() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_HEAP_DIRECT_EPOCH", "publish serialized direct writes with stores")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelayPriority {
    Inherit,
    Highest,
    Split,
}

pub(crate) fn relay_priority() -> RelayPriority {
    static MODE: OnceLock<RelayPriority> = OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var_os("LARP_OPT_RELAY_PRIORITY");
        let mode = relay_priority_mode(opt_record_priority(), value.as_deref());
        tracing::info!(?mode, "perf: relay thread priority (LARP_OPT_RELAY_PRIORITY)");
        mode
    })
}

fn relay_priority_mode(record_mode: u8, value: Option<&std::ffi::OsStr>) -> RelayPriority {
    // Keep the relay fixed during the recording workers' alternating test.
    if record_mode == 0 || !flag_on(value) {
        RelayPriority::Inherit
    } else if value.and_then(|v| v.to_str()).is_some_and(|v| v.trim().eq_ignore_ascii_case("split")) {
        RelayPriority::Split
    } else {
        RelayPriority::Highest
    }
}

fn bounded(value: Option<&str>, min: usize, max: usize, default: usize) -> usize {
    value.and_then(|v| v.trim().parse().ok()).filter(|v| (min..=max).contains(v)).unwrap_or(default)
}

/// The post-submit threshold is not a reservation. Above this baseline
/// every extension (including the default) depends on live headroom.
pub(crate) const BASE_LISTS: usize = 256;

fn list_limit(value: Option<&str>) -> usize {
    bounded(value, 1, 512, 384)
}

pub(crate) fn late_most() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let lists = list_limit(std::env::var("LARP_LATE_MOST").ok().as_deref());
        tracing::info!(lists, "perf: host list threshold, guarded above 256 (LARP_LATE_MOST)");
        lists
    })
}

/// One MiB selects the original single buffer. Larger sizes alternate
/// between two banks, each at least as large as the original.
pub(crate) fn card_differs_bytes() -> u64 {
    let mib = bounded(std::env::var("LARP_CARD_DIFFERS_MB").ok().as_deref(), 1, 16, 2);
    (mib as u64) << 20
}

/// `LARP_OPT_RECORD_PRIORITY` (opt-in, unlike the flags above): 1 (`1` or
/// `on`) raises the title's recording threads to `THREAD_PRIORITY_HIGHEST`
/// (`crate::list`'s `recording_priority`); 2 (`ab`) switches that at every
/// frame-rate line, for a measurement in one run; 0 (unset or anything
/// else) leaves them as the title made them.
pub(crate) fn opt_record_priority() -> u8 {
    *RECORD_PRIORITY.get_or_init(|| {
        let mode = record_priority_mode(std::env::var("LARP_OPT_RECORD_PRIORITY").ok().as_deref());
        tracing::info!(mode, "perf: title recording threads at HIGHEST priority (LARP_OPT_RECORD_PRIORITY)");
        mode
    })
}

/// [`opt_record_priority`]'s mode, read once.
static RECORD_PRIORITY: OnceLock<u8> = OnceLock::new();

/// [`opt_record_priority`]'s mode if it has been read (at the first reset of
/// a title list), else 0, without reading it: a report line asks this and
/// says nothing of the setting before the title has recorded anything.
pub(crate) fn record_priority_if_read() -> u8 {
    RECORD_PRIORITY.get().copied().unwrap_or(0)
}

/// The mode a value of `LARP_OPT_RECORD_PRIORITY` asks for: see
/// [`opt_record_priority`].
fn record_priority_mode(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") => 1,
        Some(v) if v.eq_ignore_ascii_case("ab") => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::flag_on;
    use std::ffi::OsStr;

    #[test]
    fn mip_workers_default_to_one_and_allow_legacy_fifo() {
        use super::mip_limit;
        for value in [None, Some(""), Some("-1"), Some("5"), Some("bad")] {
            assert_eq!(mip_limit(value), 1);
        }
        assert_eq!(mip_limit(Some(" 0 ")), 0);
        assert_eq!(mip_limit(Some(" oFf ")), 0);
        assert_eq!(mip_limit(Some(" 2 ")), 2);
        assert_eq!(mip_limit(Some("4")), 4);
    }

    #[test]
    fn relay_priority_tracks_recording_mode_unless_disabled() {
        use super::{RelayPriority::*, relay_priority_mode};
        for value in [None, Some("1"), Some("split")] {
            assert_eq!(relay_priority_mode(0, value.map(OsStr::new)), Inherit);
        }
        for mode in [1, 2] {
            assert_eq!(relay_priority_mode(mode, None), Highest);
            assert_eq!(relay_priority_mode(mode, Some(OsStr::new("1"))), Highest);
            assert_eq!(relay_priority_mode(mode, Some(OsStr::new(" SpLiT "))), Split);
            assert_eq!(relay_priority_mode(mode, Some(OsStr::new("0"))), Inherit);
            assert_eq!(relay_priority_mode(mode, Some(OsStr::new(" OFF "))), Inherit);
        }
    }

    #[test]
    fn limits_accept_trimmed_values_and_reject_unsafe_sizes() {
        use super::{bounded, list_limit};
        for value in [None, Some("0"), Some("513"), Some("-1"), Some("99999999999999999999999")] {
            assert_eq!(list_limit(value), 384);
        }
        assert_eq!(list_limit(Some("1")), 1);
        assert_eq!(list_limit(Some(" 128 ")), 128);
        assert_eq!(list_limit(Some("256")), 256);
        assert_eq!(list_limit(Some(" 512 ")), 512);
        assert_eq!(list_limit(Some(" 320 ")), 320);
        assert_eq!(list_limit(Some("384")), 384);
        assert_eq!(bounded(None, 1, 16, 2), 2);
        assert_eq!(bounded(Some("1"), 1, 16, 2), 1);
        assert_eq!(bounded(Some("16"), 1, 16, 2), 16);
        assert_eq!(bounded(Some("17"), 1, 16, 2), 2);
    }

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }

    #[test]
    fn record_priority_is_opt_in() {
        use super::record_priority_mode;
        for (v, mode) in [
            (None, 0),
            (Some(""), 0),
            (Some("0"), 0),
            (Some("off"), 0),
            (Some("yes"), 0),
            (Some("1"), 1),
            (Some(" on "), 1),
            (Some("ON"), 1),
            (Some("ab"), 2),
            (Some("AB\r\n"), 2),
        ] {
            assert_eq!(record_priority_mode(v), mode, "{v:?}");
        }
    }
}
