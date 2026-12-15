//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`block_size`]
//! bytes in three pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than a heap
//! has a heap of its own, counted.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn larp_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        best_fit: i32,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn larp_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        away: u64,
        more_than: u64,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
    ) -> HRESULT;
    fn larp_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn larp_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_where(
        heaps: *mut c_void,
        texture: *mut c_void,
        heap: *mut u64,
        used: *mut u64,
        size: *mut u64,
        len: *mut u64,
        fuller: *mut i32,
    ) -> i32;
}

/// Where a texture placed here lies (`d3d12ma/shim.cpp` `larp_d3d12ma_where`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Where {
    /// Its heap, as a number.
    pub(crate) heap: u64,
    /// The bytes taken in that heap, the heap's size, and its own piece's.
    pub(crate) used: u64,
    pub(crate) size: u64,
    pub(crate) len: u64,
    /// Another heap of its pool holds more and has its piece's room left
    /// (perhaps in pieces).
    pub(crate) fuller: bool,
}

/// Where `texture` lies, if in a heap of the pools (not one of its own, nor
/// a texture not placed here); with `fuller`, whether a fuller heap has its
/// room (a pass over the heaps), else that is false.
pub(crate) fn where_is(texture: &ID3D12Resource, fuller: bool) -> Option<Where> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let mut w = Where { heap: 0, used: 0, size: 0, len: 0, fuller: false };
    let mut found = 0;
    let asked: *mut i32 = if fuller { &mut found } else { std::ptr::null_mut() };
    // SAFETY: the allocator is live for the run; a live texture; the out
    // pointers are ours (`asked` null: no pass).
    let pooled = unsafe {
        larp_d3d12ma_where(allocator.raw, texture.as_raw(), &mut w.heap, &mut w.used, &mut w.size, &mut w.len, asked)
    };
    w.fuller = found != 0;
    (pooled != 0).then_some(w)
}

thread_local! {
    /// Textures made on this thread now are placed in the heaps there are
    /// or not at all, and only in a heap fuller than the one named
    /// ([`strict`]): that heap and its bytes taken.
    static STRICT: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
    /// The last texture made under [`strict`] found no fuller heap: its
    /// piece went back before a texture was made ([`not_fuller`]).
    static NOT_FULLER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the textures it makes placed in the heaps there are or not
/// at all: a move of a texture into a fuller heap (`crate::mips` `compact`)
/// must never make a heap. `away` is the heap the texture leaves and the
/// bytes taken in it ([`Where`]): a piece the allocator finds in that heap,
/// or in one holding no more, goes back before a texture is made in it
/// (the allocator walks its heaps in an order it sorts only a step at a
/// time, so the emptier heap left is often the first with room), and
/// [`not_fuller`] says so.
pub(crate) fn strict<R>(away: (u64, u64), f: impl FnOnce() -> R) -> R {
    /// Back to normal placement however `f` ends (a panic too).
    struct Normal;
    impl Drop for Normal {
        fn drop(&mut self) {
            STRICT.with(|s| s.set(None));
        }
    }
    NOT_FULLER.with(|n| n.set(false));
    STRICT.with(|s| s.set(Some(away)));
    let _normal = Normal;
    f()
}

/// Whether the last texture made under [`strict`] on this thread was not
/// made because its piece would have been in no fuller heap.
pub(crate) fn not_fuller() -> bool {
    NOT_FULLER.with(std::cell::Cell::get)
}

/// What the shim answers for a move into no fuller heap (`E_ABORT`).
const NOT_FULLER_HR: HRESULT = HRESULT(0x8000_4004_u32 as i32);

/// A single remaining texture pins its whole heap. On low-memory Radeon
/// cards use 8 MiB blocks so more can go back as streamed levels change
/// (16 MiB stranded ~262 MiB across 60 heaps in `193540.log`).
/// Keep the size fixed for the allocator's lifetime, even as DXGI's budget moves.
fn block_size(amd: bool, physical: u64) -> u64 {
    if amd && crate::cardmem::small_card(physical) { 8 << 20 } else { 64 << 20 }
}

/// Vodka's pressure threshold, scaled to this allocator's actual block
/// size. A nearly full pool can still strand many blocks on an 8 GiB card.
pub(crate) fn compaction_wanted(heaps: u64, taken: u64, block: u64, over: bool) -> bool {
    let free = heaps.saturating_sub(taken);
    block != 0 && free >= block.saturating_mul(3) && (over || free >= heaps.div_ceil(4))
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator {
    raw: *mut c_void,
    block: u64,
}
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

static ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    ALLOCATOR
        .get_or_init(|| {
            // SAFETY: plain queries and object creation; the allocator
            // holds the device and the adapter it is given.
            let made = unsafe {
                (|| -> windows::core::Result<Allocator> {
                    let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                        .EnumAdapterByLuid(host.device.GetAdapterLuid())?;
                    let mut allocator = std::ptr::null_mut();
                    // Best fit only with the packer (`LARP_TEX_COMPACT=1`).
                    let best_fit = crate::mips::packer_on().into();
                    let block = block_size(host.is_amd(), host.adapter_memory());
                    larp_d3d12ma_create(host.device.as_raw(), adapter.as_raw(), block, best_fit, &mut allocator)
                        .ok()?;
                    Ok(Allocator { raw: allocator, block })
                })()
            };
            match made {
                Ok(allocator) => {
                    tracing::info!(
                        "placed textures: host textures cut from D3D12 Memory Allocator's heaps of {} MB in the \
                         layer's pools, a heap made while the card's budget allows",
                        allocator.block >> 20
                    );
                    Some(allocator)
                }
                Err(e) => {
                    tracing::error!(error = %e, "placed textures: no allocator for their host textures: none is made");
                    None
                }
            }
        })
        .as_ref()
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it). `None`, said once, if the allocator or the host refuses
/// it.
#[track_caller]
pub(crate) fn texture(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let allocator = allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let strict = STRICT.with(std::cell::Cell::get);
    let grow: i32 = if strict.is_some() { 2 } else { crate::cardmem::may_grow(allocator.block).into() };
    let (away, more_than) = strict.unwrap_or((0, 0));
    // SAFETY: the allocator and the device are live; `desc` is a whole
    // description the caller holds; the out pointers are ours.
    let made = unsafe {
        larp_d3d12ma_texture(
            allocator.raw,
            host.device.as_raw(),
            desc,
            state.0,
            grow,
            away,
            more_than,
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
        )
    };
    if made.is_err() || texture.is_null() {
        // A move finding no room, or none fuller, is no error ([`strict`]).
        if grow == 2 {
            NOT_FULLER.with(|n| n.set(made == NOT_FULLER_HR));
            return None;
        }
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at("texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    Some(unsafe { ID3D12Resource::from_raw(texture) })
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_bytes(allocator.raw, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

pub(crate) fn block_bytes() -> u64 {
    ALLOCATOR.get().and_then(Option::as_ref).map_or(0, |a| a.block)
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture), and the block size; `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 4]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        larp_d3d12ma_blocks(allocator.raw, &mut count, &mut pooled);
        larp_d3d12ma_bytes(allocator.raw, &mut all, &mut taken);
    }
    Some([count, pooled, all, allocator.block])
}

#[cfg(test)]
mod tests {
    use super::{NOT_FULLER, STRICT, not_fuller, strict};

    #[test]
    fn smaller_blocks_only_on_known_small_radeons() {
        assert_eq!(super::block_size(true, 8146 << 20), 8 << 20);
        assert_eq!(super::block_size(false, 8 << 30), 64 << 20);
        assert_eq!(super::block_size(true, 0), 64 << 20);
        assert_eq!(super::block_size(true, 12 << 30), 64 << 20);
    }

    #[test]
    fn strict_placement_holds_only_inside_and_only_on_its_thread() {
        assert_eq!(STRICT.with(std::cell::Cell::get), None);
        let inside = strict((7, 9), || {
            // Another thread making textures now may still make a heap.
            let other = std::thread::spawn(|| STRICT.with(std::cell::Cell::get)).join().unwrap();
            (STRICT.with(std::cell::Cell::get), other)
        });
        assert_eq!(inside, (Some((7, 9)), None));
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after");
        // A panic inside leaves it normal too.
        assert!(std::panic::catch_unwind(|| strict((7, 9), || panic!("making failed"))).is_err());
        assert_eq!(STRICT.with(std::cell::Cell::get), None, "back to normal placement after a panic");
        // A new strict call starts with no "not fuller" left from the one before.
        NOT_FULLER.with(|n| n.set(true));
        strict((7, 9), || assert!(!not_fuller()));
    }

    unsafe extern "C" {
        fn larp_d3d12ma_test_count_fault() -> i32;
        fn larp_d3d12ma_test_lands_fuller() -> i32;
        fn larp_d3d12ma_test_counted() -> i32;
        fn larp_d3d12ma_test_over_count() -> i32;
    }

    /// A heap's count past its size (one that stayed after its heap went,
    /// counted again for a later heap at the same address) is never read
    /// as room, nor as a fuller heap to move to: `d3d12ma/shim.cpp`
    /// `has_room`, which does not subtract unchecked.
    #[test]
    fn a_count_past_a_heaps_size_is_no_room_and_no_fuller_heap() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a case: no wrap past the size; room to the byte; the stale
        // heap counted again is no fuller heap; a rightly counted one beside
        // it is; a move's piece may land in that one only.
        assert_eq!(unsafe { larp_d3d12ma_test_over_count() }, 0b1_1111);
    }

    /// The shim's heap counts are the process's: the tests that put heaps
    /// in them, or look at how many there are, run one at a time.
    static COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn counts() -> std::sync::MutexGuard<'static, ()> {
        COUNTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Without the packer (`LARP_TEX_COMPACT` unset: `best_fit` 0) a
    /// texture placed and let go leaves the heaps' counts empty all along:
    /// nothing is counted, so nothing takes their lock. With it, the heap
    /// is counted while the texture lives and not after. On the software
    /// adapter (WARP), so it needs no graphics card; where no device can
    /// be made on it, it says so and checks nothing.
    #[test]
    fn without_the_packer_a_placed_texture_is_not_counted() {
        use super::{larp_d3d12ma_create, larp_d3d12ma_texture, larp_d3d12ma_where};
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter};
        use windows::Win32::Graphics::Dxgi::IDXGIFactory4;
        use windows::core::Interface;

        let _one = counts();
        // SAFETY: plain DXGI and D3D12 calls with valid out pointers.
        let made = unsafe {
            (|| -> windows::core::Result<(IDXGIAdapter, ID3D12Device)> {
                let adapter: IDXGIAdapter =
                    CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?.EnumWarpAdapter()?;
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
                Ok((adapter, device.expect("a device")))
            })()
        };
        let (adapter, device) = match made {
            Ok(made) => made,
            Err(e) => {
                eprintln!("no device on the software adapter ({e}): not checked here");
                return;
            }
        };
        // 256 KiB of levels: over what is placed on 4 KiB, under a heap.
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        // SAFETY: a test function of the shim's with no arguments.
        let counted = || unsafe { larp_d3d12ma_test_counted() };
        assert_eq!(counted(), 0, "no heap is counted before");
        for (best_fit, while_alive, block) in [(0, 0, 64 << 20), (1, 1, 64 << 20), (1, 1, 16 << 20)] {
            let mut heaps = std::ptr::null_mut();
            // SAFETY: the device and the adapter are live; the allocator made
            // holds them (it is not let go: a test's, with the process).
            unsafe { larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), block, best_fit, &mut heaps) }
                .ok()
                .expect("an allocator");
            let mut texture = std::ptr::null_mut();
            let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
            // SAFETY: as `super::texture`'s call; a heap may be made (`grow` 1).
            unsafe {
                larp_d3d12ma_texture(
                    heaps,
                    device.as_raw(),
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON.0,
                    1,
                    0,
                    0,
                    &mut texture,
                    &mut bytes,
                    &mut how,
                    &mut saved,
                )
            }
            .ok()
            .expect("a texture");
            assert_eq!(how & 3, 0, "placed in a pool's heap (best_fit {best_fit})");
            // SAFETY: a reference the call gave us.
            let texture = unsafe { ID3D12Resource::from_raw(texture) };
            assert_eq!(counted(), while_alive, "heaps counted while the texture lives (best_fit {best_fit})");
            let (mut heap, mut used, mut size, mut len) = (0u64, 0u64, 0u64, 0u64);
            // SAFETY: the allocator and the texture are live; the out pointers are ours.
            let pooled = unsafe {
                let no_pass = std::ptr::null_mut();
                larp_d3d12ma_where(heaps, texture.as_raw(), &mut heap, &mut used, &mut size, &mut len, no_pass)
            };
            assert_eq!(pooled, while_alive, "the packer finds it only where it is counted (best_fit {best_fit})");
            if best_fit == 1 {
                assert_eq!((used, size), (bytes, block), "its heap holds its bytes alone");
            }
            drop(texture);
            // (Up to 2 s: a host may destroy a texture a little after its last reference goes.)
            let gone = (0..200).any(|_| {
                let gone = counted() == 0;
                if !gone {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                gone
            });
            assert!(gone, "no heap is counted after the texture went (best_fit {best_fit}): {}", counted());
        }
    }

    /// Which heaps a move's piece may land in (`d3d12ma/shim.cpp`
    /// `lands_fuller`): only another heap of the same pool holding more
    /// than the one left.
    #[test]
    fn a_move_lands_only_in_a_fuller_other_heap_of_its_pool() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a case: fuller other heap of the pool yes; the heap left,
        // an emptier one, one with nothing counted, a fuller heap of another
        // pool (the only fuller one) and a piece in another pool than the
        // heap left no.
        assert_eq!(unsafe { larp_d3d12ma_test_lands_fuller() }, 0b11_1111);
    }

    /// The shim's heap counts when their allocation fails (fault injected in
    /// `d3d12ma/shim.cpp`): no exception leaves the C++ side, nothing is
    /// counted, and the counts work again after.
    #[test]
    fn a_failing_heap_count_returns_cleanly_and_counts_nothing() {
        let _one = counts();
        // SAFETY: a test function of the shim's with no arguments, no device.
        // A bit a step: failed, nothing counted, counts again, taken off.
        assert_eq!(unsafe { larp_d3d12ma_test_count_fault() }, 0b1111);
    }
}
