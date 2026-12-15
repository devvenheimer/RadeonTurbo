//! WDDM video-memory residency priorities (`ID3D12Device1::SetResidencyPriority`).
//!
//! By default every D3D12 heap and committed resource receives
//! `D3D12_RESIDENCY_PRIORITY_NORMAL`. On 6–12 GiB GPUs under memory pressure,
//! WDDM's video memory manager (`VidMm`) treats render targets, depth-stencil
//! buffers, frame-generation surfaces, and GPU work heaps the same as cold
//! streamed textures or system-memory staging buffers, causing eviction stalls
//! when hot frame resources are paged out across PCIe.
//!
//! This module assigns a four-tier priority hierarchy strictly within D3D12's
//! guaranteed non-privileged range (`LOW`..=`HIGH`; `MAXIMUM` is avoided per
//! Microsoft's D3D12 guidance because it is not guaranteed on all systems):
//!
//! - [`Priority::Critical`] (`D3D12_RESIDENCY_PRIORITY_HIGH`, `0xA001_0000`):
//!   committed render targets, depth-stencil textures and depth twins, frame
//!   generation and sharpening surfaces, and card-local buffer heaps (`heaps::Kind::Card`).
//! - [`Priority::Elevated`] (`0x9000_0000`, midpoint between `NORMAL` and `HIGH`):
//!   committed unordered-access textures, shader-writable card buffers, and
//!   CPU-visible VRAM (`GPU_UPLOAD` / NVAPI CVV) allocations.
//! - *(Untouched WDDM default `NORMAL`, `0x7800_0000`)*: read-only streamed and
//!   sampled textures, so WDDM trims cold streamed textures before hot targets.
//! - [`Priority::Low`] (`D3D12_RESIDENCY_PRIORITY_LOW`, `0x5000_0000`):
//!   system-memory upload, read-back, and shared staging heaps/buffers.
//!
//! Note: D3D12 requires `SetResidencyPriority` to be called on committed
//! resources or on the owning `ID3D12Heap` (never on placed resources).
//!
//! Enabled by default; set `LARP_RESIDENCY_PRIORITY=0` (or `off`/`false`/`no`)
//! to disable for A/B testing.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_RESIDENCY_FLAG_NONE, ID3D12CommandQueue, ID3D12Device3, ID3D12Fence,
    D3D12_RESIDENCY_PRIORITY, D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESIDENCY_PRIORITY_LOW,
    ID3D12Device, ID3D12Device1, ID3D12Heap, ID3D12Pageable, ID3D12Resource,
};
use windows::core::Interface;

/// Midpoint between `D3D12_RESIDENCY_PRIORITY_NORMAL` (`0x7800_0000`) and
/// `D3D12_RESIDENCY_PRIORITY_HIGH` (`0xA001_0000`).
const PRIORITY_ELEVATED: D3D12_RESIDENCY_PRIORITY = D3D12_RESIDENCY_PRIORITY(0x9000_0000_u32 as i32);

/// Residency tier for a committed resource or `ID3D12Heap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    /// Render targets, depth-stencil buffers, frame-gen/sharpening surfaces,
    /// and card-local buffer heaps (`D3D12_RESIDENCY_PRIORITY_HIGH`).
    Critical,
    /// Shader-writable UAV textures, card UAV buffers, and CPU-visible VRAM
    /// buffers (strictly above WDDM `NORMAL`, below `Critical`).
    Elevated,
    /// System-memory upload, read-back, and shared staging allocations
    /// (`D3D12_RESIDENCY_PRIORITY_LOW`).
    Low,
}

impl Priority {
    #[inline]
    pub(crate) const fn raw(self) -> D3D12_RESIDENCY_PRIORITY {
        match self {
            Self::Critical => D3D12_RESIDENCY_PRIORITY_HIGH,
            Self::Elevated => PRIORITY_ELEVATED,
            Self::Low => D3D12_RESIDENCY_PRIORITY_LOW,
        }
    }

    #[inline]
    const fn bucket(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::Elevated => 1,
            Self::Low => 2,
        }
    }
}

/// Applied residency priority calls by tier (`[Critical, Elevated, Low]`) plus failures.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Cleared once if the runtime reports `ID3D12Device1` / `SetResidencyPriority` unsupported.
static SUPPORTED: AtomicBool = AtomicBool::new(true);

fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

/// Whether WDDM residency priority tagging is active (`LARP_RESIDENCY_PRIORITY`, default on).
#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on(std::env::var_os("LARP_RESIDENCY_PRIORITY").as_deref());
        tracing::info!(on, "residency: WDDM tiered residency priorities (LARP_RESIDENCY_PRIORITY)");
        on
    })
}

/// Whether the shared alias pool's heaps (`crate::poolheap`, cards with a
/// budget under 10 GiB) are tagged [`Priority::Critical`], as the committed
/// render targets and depth buffers they stand for are
/// (`LARP_RESIDENCY_ALIAS_POOL`, default on, `0` turns it off; needs
/// `LARP_RESIDENCY_PRIORITY` on).
///
/// Left at the default priority, that heap (about 0.5 GiB of every pass's
/// targets) ranks under the card buffer heaps and is what the system moves
/// to the PC's memory when a new heap needs room: a kernel trace of a run
/// on a card of 8 GB (issue #3789) shows a 512 MiB heap of aliased placed
/// resources at the default class moved off the card for two new 128 MiB
/// heaps of the high class, 22 failed moves back, and the wait for the card
/// at 90 to 128 ms a frame from then on. On by default since a run on a
/// card of 8 GB (issue #4650) compared the two: without it 25.9 fps fell to
/// 7.7 with the wait for the card at 98 ms, with it 26.5 fps fell only to
/// 18 to 20 with the wait at 3 to 15 ms.
pub(crate) fn alias_pool() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled() && flag_on(std::env::var_os("LARP_RESIDENCY_ALIAS_POOL").as_deref());
        tracing::info!(on, "residency: the shared alias pool's heaps at the render targets' priority (LARP_RESIDENCY_ALIAS_POOL)");
        on
    })
}

/// Classifies a committed texture's `D3D12_RESOURCE_FLAGS` bitmask into a
/// residency tier, or `None` to leave read-only/streamed textures at WDDM's
/// default `NORMAL` priority.
///
/// Bit definitions match `D3D12_RESOURCE_FLAGS`:
/// `0x1` = `ALLOW_RENDER_TARGET`, `0x2` = `ALLOW_DEPTH_STENCIL`,
/// `0x4` = `ALLOW_UNORDERED_ACCESS`.
#[inline]
pub(crate) const fn for_texture_flags(flags: u32) -> Option<Priority> {
    const ALLOW_RENDER_TARGET: u32 = 1;
    const ALLOW_DEPTH_STENCIL: u32 = 2;
    const ALLOW_UNORDERED_ACCESS: u32 = 4;
    if flags & (ALLOW_RENDER_TARGET | ALLOW_DEPTH_STENCIL) != 0 {
        Some(Priority::Critical)
    } else if flags & ALLOW_UNORDERED_ACCESS != 0 {
        Some(Priority::Elevated)
    } else {
        None
    }
}

/// Sets the WDDM residency priority of a **committed** `ID3D12Resource`.
///
/// Must not be called on placed resources (call [`set_heap`] on their owning
/// `ID3D12Heap` instead).
pub(crate) fn set_resource(device: &ID3D12Device, resource: &ID3D12Resource, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = resource.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

/// Sets the WDDM residency priority of an `ID3D12Heap` (covering all resources
/// placed inside it).
pub(crate) fn set_heap(device: &ID3D12Device, heap: &ID3D12Heap, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = heap.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

fn set_pageable(device: &ID3D12Device, pageable: &ID3D12Pageable, priority: Priority) {
    let Ok(device1) = device.cast::<ID3D12Device1>() else {
        if SUPPORTED.swap(false, Ordering::Relaxed) {
            tracing::info!("residency: ID3D12Device1 unavailable; leaving default residency priorities");
        }
        return;
    };
    let objects = [Some(pageable.clone())];
    let priorities = [priority.raw()];
    // SAFETY: `objects` and `priorities` are valid 1-element arrays backed by a live pageable.
    let result = unsafe { device1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    match result {
        Ok(()) => {
            COUNTS[priority.bucket()].fetch_add(1, Ordering::Relaxed);
        }
        Err(e) if e.code() == E_NOTIMPL || e.code() == E_NOINTERFACE => {
            if SUPPORTED.swap(false, Ordering::Relaxed) {
                tracing::info!(error = %e, "residency: SetResidencyPriority unsupported; leaving default priorities");
            }
        }
        Err(e) => {
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, ?priority, "residency: SetResidencyPriority failed (said once)");
            }
        }
    }
}

// Async paging for committed, read-only textures, adapted from Vodka
// v0.7.0 (iPixzl/larp a0267cf). The host has one device for the run.
// Issue waits *before publishing* a new resource. This covers every
// submission path without taking a paging lock in ExecuteCommandLists.
struct Queues {
    device: ID3D12Device3,
    queues: [ID3D12CommandQueue; 3],
}

static QUEUES: OnceLock<Queues> = OnceLock::new();

/// Call once after all three host queues exist. Until then all allocations
/// remain synchronous, including on a device without the paging interface.
#[allow(dead_code)] // Host integration may land separately.
pub(crate) fn init(
    device: &ID3D12Device,
    graphics: &ID3D12CommandQueue,
    compute: &ID3D12CommandQueue,
    copy: &ID3D12CommandQueue,
) {
    if !flag_on(std::env::var_os("LARP_ASYNC_RESIDENT").as_deref()) {
        tracing::info!("residency: asynchronous paging disabled (LARP_ASYNC_RESIDENT)");
        return;
    }
    let Ok(device) = device.cast::<ID3D12Device3>() else {
        tracing::info!("residency: ID3D12Device3 unavailable, creating textures resident");
        return;
    };
    if QUEUES.set(Queues { device, queues: [graphics.clone(), compute.clone(), copy.clone()] }).is_ok() {
        tracing::info!("residency: asynchronous paging of committed read-only textures (LARP_ASYNC_RESIDENT)");
    }
}

// Enqueues may complete out of order. Never share a fence between in-flight
// requests. A recycled fence always uses a strictly greater value.
struct Ticket {
    fence: ID3D12Fence,
    value: u64,
}

struct Pending {
    resource: ID3D12Resource,
    ticket: Ticket,
}

#[derive(Default)]
struct Paging {
    free: Vec<Ticket>,
    pending: Vec<Pending>,
}

static PAGING: std::sync::Mutex<Paging> = std::sync::Mutex::new(Paging { free: Vec::new(), pending: Vec::new() });
static PENDING: AtomicU64 = AtomicU64::new(0);
static ASYNC_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn paging() -> std::sync::MutexGuard<'static, Paging> {
    PAGING.lock().unwrap_or_else(|e| e.into_inner())
}

fn complete(ticket: &Ticket) -> bool {
    // SAFETY: a live fence. Device removal reports u64::MAX.
    unsafe { ticket.fence.GetCompletedValue() >= ticket.value }
}

pub(crate) fn prune() {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut retired = Vec::new();
    let mut p = paging();
    let mut i = 0;
    while i < p.pending.len() {
        if complete(&p.pending[i].ticket) {
            let done = p.pending.swap_remove(i);
            retired.push(done.resource);
            p.free.push(done.ticket);
        } else {
            i += 1;
        }
    }
    PENDING.store(p.pending.len() as u64, Ordering::Release);
    drop(p); // Release the last COM references outside the lock.
}

fn enqueue(q: &Queues, resource: &ID3D12Resource) -> windows::core::Result<()> {
    let pageable = resource.cast::<ID3D12Pageable>()?;
    prune();
    let free = paging().free.pop();
    let mut ticket = match free {
        Some(ticket) => ticket,
        None => Ticket {
            // SAFETY: plain fence creation on the resource's device.
            fence: unsafe { q.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? },
            value: 0,
        },
    };
    ticket.value += 1;
    // SAFETY: a live resource on this device. The pending entry holds both
    // objects until this particular enqueue completes. These textures are
    // required, so allow WDDM to page other allocations as for normal creation.
    unsafe {
        q.device.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable)], &ticket.fence, ticket.value)?;
    }
    ASYNC_COUNTS[0].fetch_add(1, Ordering::Relaxed);
    wait_before_publish(
        &q.queues,
        || complete(&ticket),
        |queue| {
            // SAFETY: a GPU wait on a successfully enqueued paging request.
            unsafe { queue.Wait(&ticket.fence, ticket.value) }.inspect_err(|err| {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::warn!(%err, "residency: queue wait failed, waiting on CPU (said once)");
                }
            }).is_ok()
        },
        || wait_for(&ticket.fence, ticket.value),
    );
    let mut p = paging();
    if complete(&ticket) {
        p.free.push(ticket);
    } else {
        p.pending.push(Pending { resource: resource.clone(), ticket });
        PENDING.store(p.pending.len() as u64, Ordering::Release);
    }
    Ok(())
}

fn wait_before_publish<Q>(
    queues: &[Q],
    mut complete: impl FnMut() -> bool,
    mut wait: impl FnMut(&Q) -> bool,
    cpu_wait: impl FnOnce(),
) {
    for queue in queues {
        if complete() {
            return;
        }
        if !wait(queue) {
            cpu_wait();
            return;
        }
        ASYNC_COUNTS[3].fetch_add(1, Ordering::Relaxed);
    }
}

/// A refused flag or enqueue must retry the same description (including
/// cast formats) resident. Never return a nonresident resource on failure.
fn try_paging<T, E>(
    async_ok: bool,
    mut make: impl FnMut(D3D12_HEAP_FLAGS) -> Result<Option<T>, E>,
    enqueue: impl FnOnce(&T) -> bool,
) -> Result<Option<T>, E> {
    if async_ok {
        if let Ok(Some(resource)) = make(D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT)
            && enqueue(&resource)
        {
            return Ok(Some(resource));
        }
        ASYNC_COUNTS[1].fetch_add(1, Ordering::Relaxed);
    }
    make(D3D12_HEAP_FLAG_NONE)
}

pub(crate) fn committed_texture(
    flags: u32,
    make: impl FnMut(D3D12_HEAP_FLAGS) -> windows::core::Result<Option<ID3D12Resource>>,
) -> windows::core::Result<Option<ID3D12Resource>> {
    let queues = QUEUES.get().filter(|_| for_texture_flags(flags).is_none());
    try_paging(queues.is_some(), make, |resource| {
        let Some(q) = queues else { return false };
        if let Err(err) = enqueue(q, resource) {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::info!(%err, "residency: paging refused, retrying resident (said once)");
            }
            return false;
        }
        true
    })
}

/// A descriptor can already be visible to an earlier submission, ahead
/// of our queue waits. Wait only for its own still-pending texture.
pub(crate) fn settle(resource: &ID3D12Resource) {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let wait = paging().pending.iter()
        .find(|e| e.resource.as_raw() == resource.as_raw() && !complete(&e.ticket))
        .map(|e| (e.ticket.fence.clone(), e.ticket.value));
    if let Some((fence, value)) = wait {
        ASYNC_COUNTS[2].fetch_add(1, Ordering::Relaxed);
        wait_for(&fence, value);
    }
    prune();
}

fn wait_for(fence: &ID3D12Fence, value: u64) {
    // SAFETY: a null event waits synchronously. On failure, poll until
    // completion or device removal (GetCompletedValue returns u64::MAX).
    unsafe {
        if fence
            .SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())
            .is_err()
        {
            while fence.GetCompletedValue() < value {
                std::thread::yield_now();
            }
        }
    }
}

/// Successful enqueues, resident retries, view waits and GPU waits.
pub(crate) fn async_counts() -> [u64; 4] {
    prune();
    ASYNC_COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn counts() -> [u64; 4] {
    [
        COUNTS[0].load(Ordering::Relaxed),
        COUNTS[1].load(Ordering::Relaxed),
        COUNTS[2].load(Ordering::Relaxed),
        COUNTS[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESIDENCY_PRIORITY_HIGH,
        D3D12_RESIDENCY_PRIORITY_LOW, D3D12_RESIDENCY_PRIORITY_MAXIMUM, D3D12_RESIDENCY_PRIORITY_MINIMUM,
        D3D12_RESIDENCY_PRIORITY_NORMAL, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12Device,
        ID3D12Heap, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    use super::{Priority, counts, flag_on, for_texture_flags, set_heap, set_resource};

    #[test]
    fn every_queue_is_ordered_before_publication_or_the_cpu_waits() {
        for (complete_at, fail_at, expected, cpu) in [
            (0, 3, vec![], false),
            (1, 3, vec![0], false),
            (3, 3, vec![0, 1, 2], false),
            (3, 1, vec![0, 1], true),
        ] {
            let mut calls = Vec::new();
            let mut waited = false;
            let mut checks = 0;
            super::wait_before_publish(&[0, 1, 2], || {
                checks += 1;
                checks > complete_at
            }, |&q| {
                calls.push(q);
                q != fail_at
            }, || waited = true);
            assert_eq!((calls, waited), (expected, cpu));
        }
    }

    #[test]
    fn paging_retries_the_same_texture_resident_only_on_failure() {
        use super::{D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT as ASYNC, D3D12_HEAP_FLAG_NONE as SYNC};
        for (enabled, made, accepted, expected) in [
            (false, Ok(Some(1)), false, vec![SYNC]),
            (true, Err(()), false, vec![ASYNC, SYNC]),
            (true, Ok(None), false, vec![ASYNC, SYNC]),
            (true, Ok(Some(1)), false, vec![ASYNC, SYNC]),
            (true, Ok(Some(1)), true, vec![ASYNC]),
        ] {
            let mut calls = Vec::new();
            let mut enqueued = false;
            let result = super::try_paging(enabled, |flags| {
                calls.push(flags);
                if flags == ASYNC { made } else { Ok(Some(2)) }
            }, |resource| {
                assert_eq!(*resource, 1);
                enqueued = true;
                accepted
            });
            assert_eq!(calls, expected);
            assert_eq!(enqueued, enabled && made == Ok(Some(1)));
            assert_eq!(result, Ok(Some(if accepted { 1 } else { 2 })));
        }
        assert_eq!(super::try_paging::<(), _>(true, |f| Err(f), |_| panic!()), Err(SYNC));
    }

    #[test]
    fn env_flag_defaults_on_and_respects_disable_values() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new(""))));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new("true"))));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 ", "off\r\n", "\tfalse "] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should disable residency priorities");
        }
    }

    #[test]
    fn the_alias_pool_switch_is_on_unless_turned_off() {
        // `alias_pool` reads LARP_RESIDENCY_ALIAS_POOL with `flag_on`: unset is on.
        assert!(flag_on(None));
        for on in ["", "1", "on", "ON", "true", "Yes", " 1 ", "on\r\n"] {
            assert!(flag_on(Some(OsStr::new(on))), "{on:?} should keep the alias pool's priority");
        }
        for off in ["0", "off", "OFF", "false", "no", " 0 ", "0\r\n"] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should leave the alias pool's priority alone");
        }
    }

    #[test]
    fn priority_ordering_stays_within_d3d12_guaranteed_range() {
        let min = D3D12_RESIDENCY_PRIORITY_MINIMUM.0 as u32;
        let low = Priority::Low.raw().0 as u32;
        let normal = D3D12_RESIDENCY_PRIORITY_NORMAL.0 as u32;
        let elevated = Priority::Elevated.raw().0 as u32;
        let critical = Priority::Critical.raw().0 as u32;
        let max = D3D12_RESIDENCY_PRIORITY_MAXIMUM.0 as u32;

        assert_eq!(low, D3D12_RESIDENCY_PRIORITY_LOW.0 as u32);
        assert_eq!(critical, D3D12_RESIDENCY_PRIORITY_HIGH.0 as u32);
        assert!(min < low);
        assert!(low < normal);
        assert!(normal < elevated);
        assert!(elevated < critical);
        assert!(critical < max);
    }

    #[test]
    fn texture_flags_classify_targets_uavs_and_read_only_textures() {
        // Plain read-only / streamed texture -> untouched WDDM NORMAL.
        assert_eq!(for_texture_flags(0), None);
        // Deny-shader-resource (0x8) without RT/DS/UAV -> untouched NORMAL.
        assert_eq!(for_texture_flags(0x8), None);
        // Render target, depth-stencil, or combined with UAV -> Critical.
        assert_eq!(for_texture_flags(0x1), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x1 | 0x4), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2 | 0x4), Some(Priority::Critical));
        // Compute UAV-only texture -> Elevated.
        assert_eq!(for_texture_flags(0x4), Some(Priority::Elevated));
    }

    #[test]
    #[ignore = "requires a D3D12 device supporting nonresident creation"]
    fn async_texture_is_resident_before_all_queues_and_descriptor_access() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: isolated device and three queues on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.unwrap();
        let device = device.unwrap();
        let queue = |kind| -> ID3D12CommandQueue {
            // SAFETY: plain queue creation on the live device.
            unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }) }.unwrap()
        };
        let queues = [
            queue(D3D12_COMMAND_LIST_TYPE_DIRECT),
            queue(D3D12_COMMAND_LIST_TYPE_COMPUTE),
            queue(D3D12_COMMAND_LIST_TYPE_COPY),
        ];
        super::init(&device, &queues[0], &queues[1], &queues[2]);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 512,
            Height: 512,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let before = super::async_counts();
        for _ in 0..3 {
            let texture = super::committed_texture(0, |flags| {
                let mut texture = None;
                // SAFETY: plain texture creation, kept until all queues signal.
                unsafe {
                    device.CreateCommittedResource(&heap, flags, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut texture)?;
                }
                Ok(texture)
            }).unwrap().unwrap();
            super::settle(&texture);
            for q in &queues {
                // SAFETY: the fence belongs to the same device as the queue.
                let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
                unsafe { q.Signal(&fence, 1) }.unwrap();
                super::wait_for(&fence, 1);
                // SAFETY: a plain query on a live fence.
                assert_eq!(unsafe { fence.GetCompletedValue() }, 1);
            }
        }
        let after = super::async_counts();
        assert_eq!(after[0] - before[0], 3);
        assert_eq!(after[1], before[1]);
        assert!(super::paging().pending.is_empty());
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn set_residency_priority_succeeds_for_all_tiers_on_hardware() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .expect("D3D12CreateDevice failed");
        let device = device.expect("D3D12 device missing");

        let before = counts();

        // 1. Committed DEFAULT UAV buffer -> Elevated.
        let default_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let uav_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 65536,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut uav_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &default_heap,
                D3D12_HEAP_FLAG_NONE,
                &uav_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut uav_buf,
            )
        }
        .expect("CreateCommittedResource (default) failed");
        set_resource(&device, uav_buf.as_ref().unwrap(), Priority::Elevated);

        // 2. Committed UPLOAD buffer -> Low.
        let upload_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let upload_desc = D3D12_RESOURCE_DESC { Flags: Default::default(), ..uav_desc };
        let mut upload_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed upload buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &upload_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buf,
            )
        }
        .expect("CreateCommittedResource (upload) failed");
        set_resource(&device, upload_buf.as_ref().unwrap(), Priority::Low);

        // 3. Card ID3D12Heap -> Critical.
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 65536,
            Properties: default_heap,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut card_heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation.
        unsafe { device.CreateHeap(&heap_desc, &mut card_heap) }.expect("CreateHeap failed");
        set_heap(&device, card_heap.as_ref().unwrap(), Priority::Critical);

        let after = counts();
        assert_eq!(after[0] - before[0], 1, "Critical heap priority should succeed");
        assert_eq!(after[1] - before[1], 1, "Elevated resource priority should succeed");
        assert_eq!(after[2] - before[2], 1, "Low resource priority should succeed");
        assert_eq!(after[3] - before[3], 0, "no SetResidencyPriority errors expected");
    }
}
