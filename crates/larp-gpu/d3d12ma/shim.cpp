// The layer's use of D3D12 Memory Allocator (D3D12MemAlloc.h, D3D12MemAlloc.cpp: AMD's, v3.3.0, as
// released; LICENSE.txt, NOTICES.txt), as C functions for `larp_gpu::texheap`.
//
// A texture is placed in a piece of a heap of one of three pools of the allocator's: by what the heap
// may hold (textures that are targets, and those that are not: as the lowest heap tier wants them),
// and the textures placed on 4 KiB apart from the others (below).
// The pools have a fixed heap size. That is what keeps the allocator's own budget rule out: in its
// default pools, and in a pool that sizes its heaps itself, an allocation made while the process is
// over the system's budget gets a heap of its own before the heaps there are looked at
// (`CalcAllocationParams`, `AllocateMemory`), so their free space is never taken again and every
// texture is a heap. A pool with a fixed heap size has no such path. Whether a pool may make a heap
// is the caller's word (`grow`).
//
// A small texture is placed on 4 KiB where the host allows it (`on_4k`): at the default alignment
// every texture takes a multiple of 64 KiB, and most streamed textures are smaller than that. The
// allocator asks for it only on its own `CreateResource` path, which would own the texture; here
// the caller's `AllocateMemory` is given the sizes the device answers. These textures have heaps of
// their own: tens of thousands of pieces of a few KiB, taken and given back among pieces of
// megabytes, leave free space in which no large texture fits, and a heap is then made for one with
// hundreds of megabytes free (a drive as a Series S: 12 heaps made so with 600 to 870 MB free).
//
// The piece is the texture's private data, so it goes back to the allocator when the host destroys
// the texture, whoever held it last. (With the packer, `LARP_TEX_COMPACT=1`, a `Holder` of the piece
// is, which also keeps its heap's count of bytes taken; without it nothing is counted.)
//
// No C++ exception may leave a function here: they are called from Rust, where one is undefined
// behaviour. Each `extern "C"` function is `noexcept` (a throw that got past the handling below
// would end the process, defined), and what can throw (an allocation, the counts' map, the lock)
// is caught where it happens, with what was made so far given back.
#include "D3D12MemAlloc.h"

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <mutex>
#include <new>
#include <unordered_map>

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

// The bytes taken in each heap of the pools, so that the layer can move the textures
// of nearly empty heaps into fuller ones and let those heaps go (`larp_gpu::mips` `compact`): a heap
// goes back only empty, and on long drives 0.5-0.8 GB sat free in part-used heaps. Kept only with
// the packer (`Heaps::best_fit`): without it the map stays empty and its lock is never taken.
struct Use {
    UINT64 used;
    int pool;
};
static std::mutex USE_LOCK;
static std::unordered_map<ID3D12Heap*, Use> USE;

// Tests only (`larp_d3d12ma_test_count_fault`): the next `count` fails as an allocation would.
static std::atomic<bool> FAIL_NEXT_COUNT{false};

// Adds a piece's bytes to its heap's count. False, with nothing counted, where that cannot be
// done (no memory for the map's entry, the lock failing).
static bool count(ID3D12Heap* heap, UINT64 len, int pool) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        if (FAIL_NEXT_COUNT.exchange(false)) throw std::bad_alloc();
        Use& use = USE[heap];
        use.used += len;
        use.pool = pool;
        return true;
    } catch (...) {
        return false;
    }
}

// Takes a piece's bytes off its heap's count (`find` and `erase` of a found entry do not throw;
// only the lock could, and then the count stays high, and stays if the heap goes: a later heap at
// the same address is then counted on top of it, past a heap's size. Such a count is never read as
// room: `has_room`).
static void uncount(ID3D12Heap* heap, UINT64 len) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(heap);
        if (it != USE.end()) {
            it->second.used -= it->second.used < len ? it->second.used : len;
            if (it->second.used == 0) USE.erase(it);
        }
    } catch (...) {
    }
}

// A heap of `block` bytes with `used` counted has room for `len` more. A count past the heap's size
// (a stale one, `uncount`) is no room: never `block - used` unchecked, which would wrap.
static bool has_room(UINT64 block, UINT64 used, UINT64 len) noexcept {
    return used <= block && block - used >= len;
}

// Another heap of `pool` than `self` holds more than `used` and has room for `len` (`has_room`).
// Called with `USE_LOCK` held.
static bool any_fuller(ID3D12Heap* self, int pool, UINT64 used, UINT64 len, UINT64 block) {
    for (const auto& [other, use] : USE) {
        if (other != self && use.pool == pool && use.used > used && has_room(block, use.used, len)) return true;
    }
    return false;
}

// A move's piece lands somewhere worth moving to: in a heap of `pool` (the pool it was asked of) other
// than `away` (the heap the texture leaves), with `away` of that same pool too, that held more than
// `more_than` bytes before it (`away`'s bytes) and no more than a heap's size, `block` (a count past
// it is a stale one, not a fuller heap). As `larp_d3d12ma_where` picks a move: a fuller heap of
// the texture's own pool. (The 4 KiB pool's textures go on to the other pool when theirs has no room:
// a move never does.) Read before the piece is counted. Only the lock can throw: then it is no (the
// move is skipped, nothing else changes).
static bool lands_fuller(ID3D12Heap* heap, int pool, UINT64 away, UINT64 more_than, UINT64 block) noexcept {
    ID3D12Heap* const left = reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(away));
    if (heap == left) return false;
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto from = USE.find(left);
        if (from == USE.end() || from->second.pool != pool) return false;
        auto it = USE.find(heap);
        if (it == USE.end() || it->second.pool != pool) return false;
        return it->second.used > more_than && it->second.used <= block;
    } catch (...) {
        return false;
    }
}

// The pool of a heap with pieces counted, -1 if none are (or the lock threw).
static int pool_of(UINT64 heap) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(heap)));
        return it == USE.end() ? -1 : it->second.pool;
    } catch (...) {
        return -1;
    }
}

// What `larp_d3d12ma_texture` answers for a move whose piece would land in no fuller heap: nothing was
// made, and no other pool is tried.
static const HRESULT NOT_FULLER = E_ABORT;

// What a texture holds as its private data with the packer: its piece, and what the counts above
// need when the piece goes back. (Without the packer the piece itself is set under `PIECE`.)
struct Holder final : IUnknown {
    D3D12MA::Allocation* piece;
    ID3D12Heap* heap;
    UINT64 len;
    bool pooled;
    int pool;
    std::atomic<ULONG> refs{1};

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) noexcept override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown)) {
            AddRef();
            *out = static_cast<IUnknown*>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() noexcept override { return ++refs; }
    // Never throws (the runtime calls it as the texture goes).
    ULONG STDMETHODCALLTYPE Release() noexcept override {
        const ULONG left = --refs;
        if (left == 0) {
            if (pooled) uncount(heap, len);
            piece->Release();
            delete this;
        }
        return left;
    }
};

struct Heaps {
    D3D12MA::Allocator* allocator;
    // [0] textures that are no targets, [1] targets, [2] textures placed on 4 KiB (no targets).
    D3D12MA::Pool* pools[3];
    UINT64 block;
    // With the packer (`LARP_TEX_COMPACT=1`) only: pooled pieces are placed best fit
    // (`ALLOCATION_FLAG_STRATEGY_MIN_MEMORY`) and the bytes taken per heap are counted (`USE`, a
    // `Holder` as each texture's private data). Without it, D3D12MA's default strategy, the piece
    // itself as the texture's private data and no count, lock or holder: as before the packer.
    bool best_fit;
};

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

// The allocator and its pools of heaps of `block` bytes; pieces placed best fit with `best_fit`.
extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, int best_fit,
                                          Heaps** heaps) noexcept {
    *heaps = nullptr;
    D3D12MA::ALLOCATOR_DESC desc = {};
    desc.pDevice = device;
    desc.pAdapter = adapter;
    // A heap is not zeroed at its making: a piece holds what the texture before it held anyway.
    desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
    Heaps made = {};
    made.block = block;
    made.best_fit = best_fit != 0;
    HRESULT hr = D3D12MA::CreateAllocator(&desc, &made.allocator);
    for (int i = 0; SUCCEEDED(hr) && i < 3; ++i) {
        D3D12MA::POOL_DESC pool = {};
        pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        pool.HeapFlags = holds(i == 1) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        pool.BlockSize = block;
        hr = made.allocator->CreatePool(&pool, &made.pools[i]);
    }
    if (FAILED(hr)) {
        for (D3D12MA::Pool* pool : made.pools)
            if (pool) pool->Release();
        if (made.allocator) made.allocator->Release();
        return hr;
    }
    *heaps = new (std::nothrow) Heaps(made);
    if (!*heaps) {
        for (D3D12MA::Pool* pool : made.pools) pool->Release();
        made.allocator->Release();
        return E_OUTOFMEMORY;
    }
    // With the packer: room for the counts of a run's heaps up front, so that a count seldom
    // allocates (`count` handles it failing all the same). Without it nothing is ever counted.
    if (made.best_fit) try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE.reserve(1024);
    } catch (...) {
    }
    return S_OK;
}

// The most a texture takes at the default alignment for the small alignment to be asked for it.
// The host allows 4 KiB for a texture whose most detailed level is 64 KiB at most, and such a
// texture with all its levels takes under 128 KiB; the device says whether one asked is allowed.
static const UINT64 SMALL_MOST = 128 << 10;

// DirectX-Headers exposes the COM return buffer explicitly on Windows GNU.
static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info;
    return *device->GetResourceAllocationInfo(&info, 0, 1, desc);
#endif
}

// What `desc` takes placed on 4 KiB, where that is allowed and is less than `whole` (what it takes
// at the default alignment): `desc` then names that alignment, as the placed texture's description
// must. Not for a target (the host allows those only the default) nor a texture of several samples.
// A host that cannot place on 4 KiB answers with the default alignment, with a size made larger so
// that it can align the texture itself (vkd3d-proton, where the driver wants more), or with no
// size: each leaves `desc` as it was.
static bool on_4k(ID3D12Device* device, D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* whole) {
    if (whole->SizeInBytes > SMALL_MOST || desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = allocation_info(device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

// A texture of `desc` in `state`, placed in a piece of `info`'s size and alignment (what the device
// answered for `desc`) of a heap, of the pool of the textures on 4 KiB with `on_small`; `how` as
// `larp_d3d12ma_texture`'s, without the 4.
static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, D3D12_RESOURCE_STATES state, BOOL grow,
                     UINT64 away, UINT64 more_than, ID3D12Resource** texture, UINT32* how) noexcept {
    *texture = nullptr;
    *how = 0;
    const int target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* piece = nullptr;
    HRESULT hr;
    if (info->SizeInBytes > heaps->block) {
        D3D12MA::ALLOCATION_DESC own = {};
        own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
        own.ExtraHeapFlags = holds(target);
        own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
        hr = heaps->allocator->AllocateMemory(&own, info, &piece);
        *how = 2;
    } else {
        D3D12MA::ALLOCATION_DESC in = {};
        in.CustomPool = heaps->pools[on_small ? 2 : target];
        // With the packer: best fit, so pieces pack into the fullest heaps and the others empty
        // and go back (a heap is freed only empty; 0.5-0.8 GB sat free in part-used heaps on long
        // drives). Without it, the flags are as they were.
        const auto fit = heaps->best_fit ? D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY : D3D12MA::ALLOCATION_FLAG_NONE;
        in.Flags = (D3D12MA::ALLOCATION_FLAGS)(fit | (grow == 1 ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE));
        hr = heaps->allocator->AllocateMemory(&in, info, &piece);
        // `grow` 2: in the heaps there are or not at all (a move, `larp_d3d12ma_where`).
        if (FAILED(hr) && grow == 0) {
            in.Flags = fit;
            hr = heaps->allocator->AllocateMemory(&in, info, &piece);
            *how = 1;
        }
    }
    if (FAILED(hr)) return hr;
    // A move (`grow` 2) that would land in the heap it leaves, in one no fuller, or in another pool
    // than the heap it leaves: the piece goes back before a texture is made in it. The allocator
    // walks its heaps in an order only sorted a step at a time, so the emptier heap a texture leaves
    // is often the first with room.
    const int asked = on_small ? 2 : target;
    if (grow == 2 && *how == 0 && !lands_fuller(piece->GetHeap(), asked, away, more_than, heaps->block)) {
        piece->Release();
        return NOT_FULLER;
    }
    hr = device->CreatePlacedResource(piece->GetHeap(), piece->GetOffset(), desc, state, nullptr, IID_PPV_ARGS(texture));
    if (FAILED(hr)) {
        piece->Release();
        return hr;
    }
    if (!heaps->best_fit) {
        // Without the packer nothing reads the heaps' counts: the piece is the texture's private
        // data, as before the packer (no holder, no count, no lock here or when the texture goes).
        hr = (*texture)->SetPrivateDataInterface(PIECE, piece);
        // The texture holds the piece now; where it does not, this gives the piece back.
        piece->Release();
        if (FAILED(hr)) {
            (*texture)->Release();
            *texture = nullptr;
        }
        return hr;
    }
    Holder* holder = new (std::nothrow) Holder();
    if (!holder) {
        (*texture)->Release();
        *texture = nullptr;
        piece->Release();
        return E_OUTOFMEMORY;
    }
    holder->piece = piece;
    holder->heap = piece->GetHeap();
    holder->len = piece->GetSize();
    holder->pooled = *how != 2;
    holder->pool = on_small ? 2 : target;
    if (holder->pooled && !count(holder->heap, holder->len, holder->pool)) {
        // Nothing was counted, so nothing is to be taken off: the texture, then its piece, go.
        holder->pooled = false;
        (*texture)->Release();
        *texture = nullptr;
        holder->Release();
        return E_OUTOFMEMORY;
    }
    hr = (*texture)->SetPrivateDataInterface(PIECE, holder);
    // The texture holds the piece now; where it does not, this gives the piece back.
    holder->Release();
    if (FAILED(hr) && *texture) {
        (*texture)->Release();
        *texture = nullptr;
    }
    return hr;
}

// A texture of `asked` in `state`, placed in a piece of a heap; `bytes` is the piece's size. With
// `grow` its pool may make a heap for it; without, it is placed in the heaps there are, and only
// where none has room is a heap made all the same (`how` 1: the texture is needed). A texture
// larger than a heap gets a heap of its own (`how` 2). `how` has 4 added for a texture placed on
// 4 KiB, and `saved` is what that took less than the default alignment would have. A texture the
// device said it places on 4 KiB and then does not is placed at the default alignment.
extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, BOOL grow, UINT64 away, UINT64 more_than,
                                           ID3D12Resource** texture, UINT64* bytes, UINT32* how,
                                           UINT64* saved) noexcept {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    D3D12_RESOURCE_DESC desc = *asked;
    const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(device, &desc);
    if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
    D3D12_RESOURCE_ALLOCATION_INFO info = whole;
    // A move stays in the pool of the heap it leaves: a texture that went to the other pool when
    // the 4 KiB pool had no room is moved there, not back to the 4 KiB pool.
    const bool small_pool_ok = grow != 2 || pool_of(away) == 2;
    if (small_pool_ok && on_4k(device, &desc, &info)) {
        *bytes = info.SizeInBytes;
        // (Not named `small`: the Windows headers define that as `char`.)
        const HRESULT on_4k_hr = place(heaps, device, &desc, &info, true, state, grow, away, more_than, texture, how);
        if (SUCCEEDED(on_4k_hr)) {
            *how += 4;
            *saved = whole.SizeInBytes - info.SizeInBytes;
            return S_OK;
        }
        // A move whose piece would land in no fuller heap of its pool tries no other pool.
        if (on_4k_hr == NOT_FULLER) return on_4k_hr;
        desc.Alignment = 0;
    }
    *bytes = whole.SizeInBytes;
    return place(heaps, device, &desc, &whole, false, state, grow, away, more_than, texture, how);
}

// The bytes of the allocator's heaps of the card's own memory, and those of them in pieces taken (the
// allocator's own counts; no pass over its heaps).
extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) noexcept {
    D3D12MA::Budget own = {};
    heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
}

// Where a texture of `larp_d3d12ma_texture`'s lies: its heap (as a number), the bytes taken in that
// heap, the heap's size, and its own piece's bytes. 0: not one of a pool's heaps (a heap of its own,
// or not ours). `fuller`: another heap of its pool holds more and has the room of its piece left
// (that room may be in pieces: a move may still find none).
extern "C" int larp_d3d12ma_where(Heaps* heaps, ID3D12Resource* texture, UINT64* heap, UINT64* used, UINT64* size,
                                  UINT64* len, int* fuller) noexcept {
    if (fuller) *fuller = 0;
    // Without the packer a texture's private data is its piece, not a `Holder`, and nothing is counted.
    if (!heaps->best_fit) return 0;
    IUnknown* data = nullptr;
    UINT bytes = sizeof(data);
    if (FAILED(texture->GetPrivateData(PIECE, &bytes, &data)) || !data) return 0;
    Holder* holder = static_cast<Holder*>(data);
    int pooled = 0;
    // Only the lock can throw here: then the texture is reported as not placed in a pool (no move).
    if (holder->pooled) try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(holder->heap);
        *heap = reinterpret_cast<UINT64>(holder->heap);
        *used = it == USE.end() ? 0 : it->second.used;
        *size = heaps->block;
        *len = holder->len;
        pooled = 1;
        if (fuller && any_fuller(holder->heap, holder->pool, *used, holder->len, heaps->block)) *fuller = 1;
    } catch (...) {
        pooled = 0;
        if (fuller) *fuller = 0;
    }
    data->Release();
    return pooled;
}

// The pools' heaps: their count and bytes (a pass over them, for a line said now and then). What
// `larp_d3d12ma_bytes` counts beyond these bytes is in heaps of one texture.
extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) noexcept {
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        D3D12MA::Statistics s = {};
        pool->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
}

// Tests only: how many heaps have bytes counted (-1: the lock threw).
extern "C" int larp_d3d12ma_test_counted() noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        return static_cast<int>(USE.size());
    } catch (...) {
        return -1;
    }
}

// Tests only: which heaps a move's piece may land in (`lands_fuller`), on made-up heaps. A bit a case
// that held (63: all): a fuller other heap of the pool yes; the heap left no; an emptier or equal heap
// no; a heap with nothing counted no; a fuller heap of another pool no (the only fuller one there is);
// a fuller heap of the pool when the heap left is of another pool no.
extern "C" int larp_d3d12ma_test_lands_fuller() noexcept {
    auto at = [](std::uintptr_t a) { return reinterpret_cast<ID3D12Heap*>(a); };
    ID3D12Heap* const left = at(0x2000);
    ID3D12Heap* const fuller = at(0x3000);
    ID3D12Heap* const emptier = at(0x4000);
    ID3D12Heap* const none = at(0x5000);
    ID3D12Heap* const other_pool = at(0x6000);
    ID3D12Heap* const left_small = at(0x7000);
    const UINT64 away = reinterpret_cast<UINT64>(left);
    // Put in directly, not by `count`: the count fault test may be failing the next count meanwhile.
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE[left] = Use{8 << 20, 0};
        USE[fuller] = Use{40 << 20, 0};
        USE[emptier] = Use{8 << 20, 0};
        USE[other_pool] = Use{40 << 20, 2};
        USE[left_small] = Use{8 << 20, 2};
    } catch (...) {
        return 0;
    }
    const bool yes = lands_fuller(fuller, 0, away, 8 << 20, 64 << 20);
    const bool not_left = !lands_fuller(left, 0, away, 8 << 20, 64 << 20);
    const bool not_emptier = !lands_fuller(emptier, 0, away, 8 << 20, 64 << 20);
    const bool not_none = !lands_fuller(none, 0, away, 8 << 20, 64 << 20);
    // The only fuller heap is of another pool: asked of the left heap's pool, the piece is in
    // `emptier`, and `other_pool` changes nothing; asked of the other pool, the texture's pool differs.
    const bool not_other_pool = !lands_fuller(emptier, 0, away, 8 << 20, 64 << 20) &&
                                !lands_fuller(other_pool, 2, away, 8 << 20, 64 << 20);
    // A texture of the 4 KiB pool's heap whose piece is asked of the other pool (its own had no room).
    const bool not_across = !lands_fuller(fuller, 0, reinterpret_cast<UINT64>(left_small), 8 << 20, 64 << 20);
    uncount(left, 8 << 20);
    uncount(fuller, 40 << 20);
    uncount(emptier, 8 << 20);
    uncount(other_pool, 40 << 20);
    uncount(left_small, 8 << 20);
    return (yes ? 1 : 0) | (not_left ? 2 : 0) | (not_emptier ? 4 : 0) | (not_none ? 8 : 0) |
           (not_other_pool ? 16 : 0) | (not_across ? 32 : 0);
}

// Tests only: a count past a heap's size is never room. A bit a case that held (31: all): `has_room`
// does not wrap for a count past the size; it has room to the byte and not a byte more; a heap whose
// count stayed after it went (a failed `uncount`), counted again at the same address past its size,
// is no fuller heap for a texture to move to (`any_fuller`); a heap rightly counted beside it still
// is; and a move's piece may land in that one only (`lands_fuller`).
extern "C" int larp_d3d12ma_test_over_count() noexcept {
    auto at = [](std::uintptr_t a) { return reinterpret_cast<ID3D12Heap*>(a); };
    const UINT64 block = 64 << 20;
    ID3D12Heap* const left = at(0x8000);
    ID3D12Heap* const stale = at(0x9000);
    ID3D12Heap* const good = at(0xa000);
    const bool no_wrap = !has_room(block, block + 1, 1) && !has_room(block, UINT64_MAX, 1);
    const bool exact = has_room(block, 60 << 20, 4 << 20) && !has_room(block, 60 << 20, (4 << 20) + 1);
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE[left] = Use{8 << 20, 0};
        // What a failed `uncount` left of a heap that went.
        USE[stale] = Use{40 << 20, 0};
    } catch (...) {
        return 0;
    }
    // A new heap at that address has a piece counted: 80 MB in a heap of 64.
    if (!count(stale, 40 << 20, 0)) return 0;
    bool not_fuller = false, with_good = false;
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        not_fuller = USE[stale].used > block && !any_fuller(left, 0, 8 << 20, 1 << 20, block);
        USE[good] = Use{40 << 20, 0};
        with_good = any_fuller(left, 0, 8 << 20, 1 << 20, block);
    } catch (...) {
        return 0;
    }
    const UINT64 away = reinterpret_cast<UINT64>(left);
    const bool landed = !lands_fuller(stale, 0, away, 8 << 20, block) && lands_fuller(good, 0, away, 8 << 20, block);
    uncount(left, 8 << 20);
    uncount(stale, 80 << 20);
    uncount(good, 40 << 20);
    return (no_wrap ? 1 : 0) | (exact ? 2 : 0) | (not_fuller ? 4 : 0) | (with_good ? 8 : 0) | (landed ? 16 : 0);
}

// Tests only: the counts' failure path. A count made to fail as an allocation would must return
// (no exception), count nothing, and leave the next count and its taking off working.
extern "C" int larp_d3d12ma_test_count_fault() noexcept {
    ID3D12Heap* const heap = reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(0x1000));
    auto counted = [&]() noexcept -> bool {
        try {
            std::lock_guard<std::mutex> g(USE_LOCK);
            return USE.find(heap) != USE.end();
        } catch (...) {
            return true;
        }
    };
    FAIL_NEXT_COUNT = true;
    const bool failed = !count(heap, 4096, 0);
    const bool none = !counted();
    const bool then = count(heap, 4096, 0) && counted();
    uncount(heap, 4096);
    const bool gone = !counted();
    // A bit for each step that held (15: all), so that a failing test says which.
    return (failed ? 1 : 0) | (none ? 2 : 0) | (then ? 4 : 0) | (gone ? 8 : 0);
}
