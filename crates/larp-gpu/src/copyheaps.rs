//! Small buffer packing adapted from larpcity/larp v1.3.1-amd-rc.4 (2554c234).
//! Native Radeon drivers can charge 256 KiB for a committed 64 KiB copy.
//! Keep the existing alias pool and owned slabs first in line. Only pack
//! copies that would otherwise each need a committed allocation.

use std::sync::{Mutex, Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_GPU_UPLOAD,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATE_COMMON, ID3D12Heap, ID3D12Resource,
};

const ALIGN: u64 = 64 << 10;
pub(crate) const HEAP: u64 = 4 * ALIGN;

fn eligible(amd: bool, wine: bool, physical: u64) -> bool {
    amd && !wine && crate::cardmem::small_card(physical)
}

/// `LARP_COPY_PACK=0` (or `off`, `false`, `no`) turns packing off, for an
/// A/B run on the same build. Anything else, or unset, leaves it on.
fn switched_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.and_then(|v| v.to_str()).is_some_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

// Callers round their reservations to the placement alignment.
// Never recycle a range, even after a failed placement. New copies must
// start zeroed and old GPU references may outlive their CPU-side owners.
#[derive(Default)]
struct Cursor(u64);

impl Cursor {
    fn reserve(&mut self, size: u64) -> Option<u64> {
        let offset = self.0;
        if size == 0 || size >= HEAP || size % ALIGN != 0 || size > HEAP - offset {
            return None;
        }
        self.0 += size;
        Some(offset)
    }
}

// Preserve at most one never-used tail of each size. Alternating
// 128/192 KiB requests used to abandon the other 128/64 KiB on each
// rollover. Prefer the shortest fitting tail, and release full heaps
// immediately. Placed resources keep the heap independently.
type Tails<H> = [Option<(H, Cursor)>; 3];
type Current = Mutex<Tails<ID3D12Heap>>;
static COPIES: Current = Mutex::new([None, None, None]);
static LISTS: Current = Mutex::new([None, None, None]);
static MAPPED: Current = Mutex::new([None, None, None]);

fn fill<H: Clone>(tails: &mut Tails<H>, size: u64, new_heap: impl FnOnce() -> Option<H>) -> Option<(H, u64)> {
    let mut fresh = Cursor::default();
    fresh.reserve(size)?;
    let first = (size / ALIGN - 1) as usize;
    let (heap, at, cursor) = if let Some((heap, mut cursor)) = tails[first..].iter_mut().find_map(Option::take) {
        let at = cursor.reserve(size)?;
        (heap, at, cursor)
    } else {
        (new_heap()?, 0, fresh)
    };
    let left = (HEAP - cursor.0) / ALIGN;
    if left != 0 {
        tails[left as usize - 1] = Some((heap.clone(), cursor));
    }
    Some((heap, at))
}

/// Drop only the allocator's references. Any live placed resource holds
/// its own, including a placement still being created outside the lock.
pub(crate) fn trim() {
    for pool in [&COPIES, &LISTS, &MAPPED] {
        let tails = std::mem::take(&mut *pool.lock().unwrap_or_else(|e| e.into_inner()));
        drop(tails);
    }
}

#[test]
fn packing_fills_tails_without_reusing_any_range() {
    let mut tails = [None, None, None];
    let mut made = 0;
    let mut take = |units| fill(&mut tails, units * ALIGN, || { made += 1; Some(made) });
    assert_eq!(take(2), Some((1, 0)));
    assert_eq!(take(3), Some((2, 0)));
    assert_eq!(take(1), Some((2, 3 * ALIGN)));
    assert_eq!(take(2), Some((1, 2 * ALIGN)));
    assert_eq!(take(0), None);
    assert_eq!(take(4), None);
    assert_eq!(made, 2);
    assert!(tails.iter().all(Option::is_none));
}

fn place(
    host: &crate::host::Host,
    size: u64,
    pool: &Current,
    new_heap: impl FnOnce() -> Option<ID3D12Heap>,
) -> Option<(ID3D12Heap, u64)> {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| {
        let on = eligible(host.is_amd(), crate::host::on_wine(), host.adapter_memory());
        if on && switched_off(std::env::var_os("LARP_COPY_PACK").as_deref()) {
            tracing::info!("host copies: small Radeon buffer packing off (LARP_COPY_PACK)");
            return false;
        }
        on
    }) {
        return None;
    }
    fill(&mut pool.lock().unwrap_or_else(|e| e.into_inner()), size, new_heap)
}

/// Create the resource outside the allocator lock. Each resource retains
/// its heap through destruction. Any failure takes the committed path.
pub(crate) fn buffer(
    size: u64,
    make: impl FnOnce(&ID3D12Heap, u64) -> Option<ID3D12Resource>,
) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    let (heap, offset) = place(host, size, &COPIES, || {
        let heap = host.buffer_heap(crate::hostmem::Pool::Copies, HEAP)?;
        crate::host::name(&heap, || "small Radeon host copies".to_owned());
        Some(heap)
    })?;
    let resource = make(&heap, offset).filter(|r| crate::poolheap::hold(r, &heap))?;
    static FIRST: Once = Once::new();
    FIRST.call_once(|| {
        tracing::info!("host copies: packing small Radeon buffers into 256 KiB heaps")
    });
    Some(resource)
}

/// Small default-heap scratch buffers need distinct resources and states,
/// but can share the backing allocation. Keep the requested view size.
pub(crate) fn list_buffer(host: &crate::host::Host, size: u64) -> Option<ID3D12Resource> {
    let (heap, offset) = place(host, size.checked_next_multiple_of(ALIGN)?, &LISTS, || {
        host.buffer_heap(crate::hostmem::Pool::Bind, HEAP)
    })?;
    host.uav_buffer_from(&heap, offset, size).filter(|r| crate::poolheap::hold(r, &heap))
}

/// GPU_UPLOAD and DEFAULT cannot share a heap. Give each list its own
/// resource and mapping as before. Only the backing allocation is shared.
pub(crate) fn mapped_scratch(
    host: &crate::host::Host,
    desc: &D3D12_RESOURCE_DESC,
) -> Option<(ID3D12Resource, *mut u8)> {
    let (heap, offset) = place(host, desc.Width, &MAPPED, || {
        let props = D3D12_HEAP_DESC {
            SizeInBytes: HEAP,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            ..Default::default()
        };
        let mut heap = None;
        // SAFETY: the caller checked GPUUploadHeapSupported on this device.
        unsafe { host.device.CreateHeap(&props, &mut heap) }.ok()?;
        let heap = heap?;
        crate::hostmem::heap(crate::hostmem::Pool::Bind, &heap);
        crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Elevated);
        Some(heap)
    })?;
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: a fresh, aligned, disjoint range in this buffer-only heap.
    unsafe {
        host.device.CreatePlacedResource(&heap, offset, desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer)
    }.ok()?;
    let buffer = buffer.filter(|b| crate::poolheap::hold(b, &heap))?;
    let mut data = std::ptr::null_mut();
    // SAFETY: the resource holds the heap for the lifetime of the mapping.
    unsafe { buffer.Map(0, None, Some(&mut data)) }.ok()?;
    static FIRST: Once = Once::new();
    FIRST.call_once(|| tracing::info!("list scratch: packing mapped Radeon buffers into 256 KiB heaps"));
    Some((buffer, data.cast()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_small_native_radeons_pack_copies() {
        assert!(eligible(true, false, 8 << 30));
        assert!(!eligible(false, false, 8 << 30));
        assert!(!eligible(true, true, 8 << 30));
        assert!(!eligible(true, false, 0));
        assert!(!eligible(true, false, 12 << 30));
    }

    #[test]
    fn packing_switch_reads_its_words() {
        use std::ffi::OsStr;
        for off in ["0", "off", "FALSE", " no "] {
            assert!(switched_off(Some(OsStr::new(off))), "{off}");
        }
        for on in ["1", "on", "", "yes"] {
            assert!(!switched_off(Some(OsStr::new(on))), "{on}");
        }
        assert!(!switched_off(None));
    }

    #[test]
    fn copies_never_overlap_or_cross_a_heap() {
        let mut c = Cursor::default();
        for i in 0..4 {
            assert_eq!(c.reserve(ALIGN), Some(i * ALIGN));
        }
        assert_eq!(c.reserve(ALIGN), None);
        let mut c = Cursor::default();
        assert_eq!(c.reserve(3 * ALIGN), Some(0));
        for size in [0, 1, ALIGN - 1, 2 * ALIGN, HEAP, u64::MAX] {
            assert_eq!(c.reserve(size), None);
        }
        assert_eq!(c.reserve(ALIGN), Some(3 * ALIGN));
        assert_eq!(Cursor::default().reserve(HEAP), None);
    }

    #[test]
    #[ignore = "requires GPU_UPLOAD on a small native Radeon with D3D12"]
    fn mapped_scratch_keeps_disjoint_resources_alive_after_rollover() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

        let host = crate::host::host().unwrap();
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: ALIGN,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let usage = || host.video_memory().unwrap()[1];
        let before = usage();
        let live: Vec<_> = (0..512).map(|_| mapped_scratch(host, &desc).unwrap()).collect();
        eprintln!("512 mapped chunks, local delta {} KiB", usage().saturating_sub(before) >> 10);
        let mut addresses = Vec::new();
        for (i, (buffer, ptr)) in live.iter().enumerate() {
            // SAFETY: the distinct resources remain mapped and live.
            unsafe {
                ptr.cast::<u32>().write(i as u32);
                addresses.push(buffer.GetGPUVirtualAddress());
            }
        }
        addresses.sort_unstable();
        assert_ne!(addresses[0], 0);
        assert!(addresses.windows(2).all(|pair| pair[1] - pair[0] >= ALIGN));
    }

    #[test]
    #[ignore = "requires a small native Radeon and D3D12"]
    fn compare_copy_allocations_on_radeon() {
        if switched_off(std::env::var_os("LARP_COPY_PACK").as_deref()) {
            eprintln!("small Radeon buffer packing is off (LARP_COPY_PACK): nothing to compare");
            return;
        }
        use windows::Win32::Graphics::Direct3D12::ID3D12InfoQueue;
        use windows::core::Interface;

        let host = crate::host::host().expect("D3D12 adapter");
        let queue = crate::host::d3d12_debug_on().then(|| {
            host.device
                .cast::<ID3D12InfoQueue>()
                .expect("D3D12 debug layer requires Windows Graphics Tools")
        });
        if let Some(q) = &queue {
            // SAFETY: this test runs alone on the device.
            unsafe { q.ClearStoredMessages() };
        }
        let usage = || host.video_memory().unwrap()[1];
        for packed in [false, true] {
            let before = usage();
            let resources: Vec<_> = (0..1024)
                .map(|i| {
                    if !packed && i % 2 == 0 {
                        host.uav_buffer(crate::hostmem::Pool::Copies, ALIGN)
                            .unwrap()
                    } else if !packed {
                        host.owned_title_buffer(ALIGN, None).unwrap()
                    } else if i % 2 == 0 {
                        buffer(ALIGN, |h, at| host.uav_buffer_from(h, at, ALIGN)).unwrap()
                    } else {
                        buffer(ALIGN, |h, at| host.owned_title_buffer(ALIGN, Some((h, at))))
                            .unwrap()
                    }
                })
                .collect();
            eprintln!(
                "1024 x 64 KiB copies, packed={packed}, local delta {} KiB",
                usage().saturating_sub(before) >> 10
            );
            let mut addresses: Vec<_> = resources
                .iter()
                .map(|r| {
                    // SAFETY: all buffers and their heaps are still live.
                    unsafe { r.GetGPUVirtualAddress() }
                })
                .collect();
            addresses.sort_unstable();
            assert_ne!(addresses[0], 0);
            assert!(addresses.windows(2).all(|a| a[1] - a[0] >= ALIGN));
        }
        if let Some(q) = queue {
            // SAFETY: a query on the live device's debug queue.
            assert_eq!(unsafe { q.GetNumStoredMessages() }, 0);
        }
    }
}
