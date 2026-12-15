//! A stand-in for the indirect light the title traces rays for, on a card
//! without host ray queries (below ray-tracing tier 1.1, `crate::rt`).
//!
//! There the title's rays find nothing: no structures are built. Its program
//! that resolves the diffuse light of its screen probes
//! (`CS_ScreenProbes_TemporalResolve_*`) then leaves the sky's light
//! outdoors, nothing indoors (walls are black where no lamp or sun reaches)
//! and, in blocks of the picture's tiles, what the probes' memory held. Right
//! after that program the light is raised to an estimate and bounded by a
//! multiple of it.
//!
//! Ported from Victory (crates/victory-gpu/src/ambient.rs, the GTX 1660
//! fork's diffuse part, GPL-3.0-or-later). That a stand-in can be put there,
//! and the shade in creases, are beloooo's find (VIctory-Belobug-AMD,
//! 06031237, 4f45ab88, cd9f78ce), which puts a constant there. The estimate
//! is worked out from the frame instead, so it follows the hour, the room and
//! its lamps: the light the visible surfaces send out (the title keeps it for
//! its own screen traces: `CS_CacheScreenSpaceRadiance`, the frame before) is
//! averaged in 64x36 cells, and every point gets the mean of the cells
//! weighted by the share of its surroundings they cover, as a directional
//! value (first-order harmonics at 160x90 points, taken between them by
//! depth). What it assumes: what is not on screen sends out what is (with a
//! slow mean, so that turning into a dark corner is not black at once). No
//! occlusion but the creases'.
//!
//! Reflections are traced too, at half the picture's size: rays the title's
//! screen-space march resolves take the light seen on screen; the others
//! find nothing, and `CS_RayMiss_*` gives each the sky's light (indoors 10 to
//! 30 times the room's: floors, eyes and glass shine). Right after that
//! program the same estimate, taken along the reflected direction, is put
//! in its place ([`Role::Miss`]); the screen-space resolve that comes next
//! still writes what it found over it.
//!
//! `LARP_AMBIENT`:
//! - unset: the estimate at [`SHARE`] (the share tested on a GTX 1660 SUPER).
//! - `0`/`off`: the title's own output.
//! - a number: that share of the estimate (1: all of it).
//! - `constant:<level>`: the same light everywhere, as beloooo's fork has it.
//!
//! `LARP_AMBIENT_SHADE=<strength>,<radius in metres>` sets the creases.
//! On AMD, `LARP_AMBIENT_FAST=0` restores row order and UAV reads in gather.
//! `LARP_AMBIENT_REFLECT_FIX=0` restores the full-size depth proxy for misses.
//! `LARP_AMBIENT_DIAG=1` logs dispatches, including skipped reflection layers.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, host};

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Gives the reflection rays that found nothing the sky's light
    /// (`CS_RayMiss`, not `CS_RayMiss_Volumetrics` nor the screen probes').
    Miss,
}

/// The program's part in this, by its name in the container.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if is_miss(container) {
        Some(Role::Miss)
    } else {
        None
    }
}

/// `CS_RayMiss_` and the eight hex digits of a variant's hash.
fn is_miss(container: &[u8]) -> bool {
    const NAME: &[u8] = b"CS_RayMiss_";
    container.windows(NAME.len() + 9).any(|w| {
        w.starts_with(NAME) && w[NAME.len()..NAME.len() + 8].iter().all(u8::is_ascii_hexdigit) && w[NAME.len() + 8] == b'_'
    })
}

/// Where the resolve writes the diffuse light (R9G9B9E5 as 32-bit integers)
/// and reads the scene's depth, and where the other writes the light of
/// visible surfaces: root parameter and place in its table, in dwords (as
/// Victory found them; other places are searched by format and size).
pub(crate) const LIGHT: (u8, u32) = (1, 176);
pub(crate) const DEPTH: (u8, u32) = (0, 464);
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// The images' formats: R32_UINT holding R9G9B9E5, R11G11B10_FLOAT.
pub(crate) const LIGHT_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32_UINT;
pub(crate) const RADIANCE_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R11G11B10_FLOAT;
/// Where the miss program writes the reflected light (R11G11B10, half the
/// picture's size) and reads the depth it is given (32-bit, the picture's
/// size).
pub(crate) const MISS_LIGHT: (u8, u32) = (1, 104);
/// CS_RayMiss_de6b91a6 loads t331 at the ray's own coordinates. It multiplies
/// the camera basis by this linear depth. t101 below is a visibility test
/// against t102, which can read sky even for a valid foreground ray.
pub(crate) const RAY_DEPTH: (u8, u32) = (1, 96);
pub(crate) const MISS_DEPTH: (u8, u32) = (0, 1000);
/// The miss program's first root constant: which surfaces its rays are of.
/// Water's are left as they are (the depth there is of what lies under it).
pub(crate) const MISS_OPAQUE: u32 = 0;
pub(crate) const MISS_ALPHA: u32 = 1;
/// The share of the estimate reflections take (Victory's
/// `VICTORY_AMBIENT_SPECULAR=1`, none of the title's sky kept).
const REFLECTED: f32 = 1.0;

/// The share of the estimate with `LARP_AMBIENT` unset: Victory's GTX 1660
/// preset (4 and 2.5 too bright).
const SHARE: f32 = 1.8;

pub(crate) fn diagnostics() -> bool {
    static DIAG: OnceLock<bool> = OnceLock::new();
    *DIAG.get_or_init(|| std::env::var("LARP_AMBIENT_DIAG").is_ok_and(|v| v == "1"))
}

/// Optional reflection scale override (`LARP_AMBIENT_REFLECT`, defaults to [`REFLECTED`]).
fn reflect_scale() -> f32 {
    static SCALE: OnceLock<f32> = OnceLock::new();
    *SCALE.get_or_init(|| {
        std::env::var("LARP_AMBIENT_REFLECT")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(REFLECTED)
    })
}

/// During warm-up, place and gather still need the full-size reverse-Z view.
pub(crate) fn use_ray_depth() -> bool {
    static FIX: OnceLock<bool> = OnceLock::new();
    GATHERED.load(Ordering::Relaxed)
        && *FIX.get_or_init(|| !std::env::var("LARP_AMBIENT_REFLECT_FIX").is_ok_and(|v| v.trim() == "0"))
}

pub(crate) fn ray_depth_format(d: &D3D12_RESOURCE_DESC, image: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    if (d.Width, d.Height) != (image.Width, image.Height) || d.SampleDesc.Count != 1 {
        return None;
    }
    match d.Format {
        DXGI_FORMAT_R16_FLOAT | DXGI_FORMAT_R16_TYPELESS => Some(DXGI_FORMAT_R16_FLOAT),
        DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_TYPELESS => Some(DXGI_FORMAT_R32_FLOAT),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: Option<&str>) -> Set {
    let Some(set) = set else {
        return Set::Estimate(SHARE);
    };
    let number = |t: &str| t.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    match set.trim().strip_prefix("constant:") {
        Some(level) => number(level).map_or(Set::Off, Set::Constant),
        None => number(set).map_or(Set::Off, Set::Estimate),
    }
}

fn set() -> Set {
    static SET: OnceLock<Set> = OnceLock::new();
    *SET.get_or_init(|| parse(std::env::var("LARP_AMBIENT").ok().as_deref()))
}

/// Whether the stand-in runs with `set` and host ray queries `queries`: only
/// where the title's rays find nothing.
fn on_with(set: Set, queries: bool) -> bool {
    set != Set::Off && !queries
}

/// Whether the stand-in is on.
pub(crate) fn on() -> bool {
    on_with(set(), crate::rt::host_queries())
}

/// Strength and radius of the creases' shade.
fn shade() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        let mut shade = [1.0, 0.6];
        let set = std::env::var("LARP_AMBIENT_SHADE").unwrap_or_default();
        for (to, v) in shade.iter_mut().zip(set.split(',')) {
            if let Ok(v) = v.trim().parse() {
                *to = v;
            }
        }
        shade
    })
}

/// The format a shader reads the depth plane of a texture of `format` as.
pub(crate) fn depth_read(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
        _ => None,
    }
}

const SOURCE: &str = r#"
#ifdef FAST_CELLS
#define RS "RootConstants(num32BitConstants=10, b0), DescriptorTable(SRV(t0), UAV(u0)), UAV(u1), UAV(u2), SRV(t1)"
#else
#define RS "RootConstants(num32BitConstants=10, b0), DescriptorTable(SRV(t0), UAV(u0)), UAV(u1), UAV(u2)"
#endif
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are.
#if defined(FAST_CELLS) && defined(GATHER)
StructuredBuffer<float4> cells : register(t1);
#else
RWStructuredBuffer<float4> cells : register(u1);
#endif
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
#ifdef RAY_DEPTH
    // The prepass has already inverted the projection. Reject empty texels
    // before taking differences with neighbouring surface positions.
    float z = d > 0.0 && d < 1000.0 ? d : 1000.0;
#else
    float z = min(near / max(d, 1e-7), 1000.0);
#endif
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
        // Lamps and glints count, but not for everything.
        c /= max(1.0, dot(c, LUMA) / 20.0);
        sum += c;
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void mean() {
    float3 sum = 0;
    // Expose independent loads while keeping the sum in row-major order.
    // CELLS is 64 * 36, so there is no partial batch.
    for (uint base = 0; base < CELLS; base += 4) {
        [unroll]
        for (uint j = 0; j < 4; j++) sum += cells[base + j].rgb;
    }
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, follow) : now, 1.0);
}
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
[RootSignature(RS)]
// Fill a wave64 or two waves of 32. Each point still sums the same cells in order.
[numthreads(32, 2, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef REFLECT
RWTexture2D<float3> reflected : register(u0);
// Each texel of the reflections' image (half the picture's size): the light
// the points around send along the reflected direction, as `raise` takes it
// along the normal; `level` is the share.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void reflect_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float2 size = float2(width, height);
#ifdef RAY_DEPTH
    int2 p = int2(at.xy);
#else
    int2 p = int2((float2(at.xy) + 0.5) * size / float2(w, h));
#endif
    float3 c = seen(p, size);
    // Nothing is reflected by the sky.
    if (c.z >= 999.0) return;
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 v = normalize(c);
    float3 ray = v - 2.0 * dot(v, n) * n;
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level;
    reflected[at.xy] = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
#ifdef STRIP_WIDTH
    // Visit nearby groups together so the 12 widely spaced depth taps reuse
    // cached texels. Restore screen coordinates before the bounds check and noise.
    at.x += at.z * STRIP_WIDTH;
#endif
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is (as in beloooo's cd9f78ce).
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float3 found;
    if (constant > 0.0) {
        found = float3(1.0, 0.98, 0.94) * constant * open;
        light[p] = pack(found);
        return;
    }
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
    float3 was = unpack(light[p]);
    // Magenta/violet garbage the probes' memory held (green far under red and
    // blue), and the bluer kind of it: dropped, as VIctory-Belobug-AMD does.
    // The sky's light keeps green above 0.4x blue, sunsets keep blue low, so
    // neither is touched.
    if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    if (was.b > 2.5 * was.g && was.b > was.r && was.b > 0.02) was = 0.0;
    // What the program left counts as far as it can be true: the sky's light
    // outdoors, not the blocks of other memory.
    float top = max(dot(found, LUMA) * most, 1e-6);
    float has = dot(was, LUMA);
    was *= min(1.0, top / max(has, 1e-6));
    light[p] = pack(max(was, found));
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;
/// Exact coverage of PX x PY. The gather shader has no bounds check.
const GATHER_GROUPS: [u32; 2] = [160 / 32, 90 / 2];
/// Eight 8x8 groups across. Each dispatch Z slice covers one full-height strip.
const STRIP_WIDTH: u32 = 64;

fn raise_groups(width: u32, height: u32, strips: bool) -> [u32; 3] {
    let columns = if strips { width.min(STRIP_WIDTH) } else { width };
    let slices = if strips { width.div_ceil(STRIP_WIDTH) } else { 1 };
    [columns.div_ceil(8), height.div_ceil(8), slices]
}

fn shader_source(part: &str, strips: bool) -> String {
    let part = if part == "RAY_DEPTH" { "RAY_DEPTH\n#define REFLECT" } else { part };
    if strips && part == "RAISE" {
        format!("#define RAISE\n#define FAST_CELLS\n#define STRIP_WIDTH {STRIP_WIDTH}\n{SOURCE}")
    } else if strips {
        format!("#define {part}\n#define FAST_CELLS\n{SOURCE}")
    } else {
        format!("#define {part}\n{SOURCE}")
    }
}

/// View pairs (depth, image) the pass cycles through in its heap: far more
/// than the dispatches of the frames in flight.
const PAIRS: u32 = 256;

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    strips: bool,
    reflect: ID3D12PipelineState,
    reflect_ray: ID3D12PipelineState,
    cells: ID3D12Resource,
    points: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device, strips: bool, buffer: impl Fn(u64) -> Option<ID3D12Resource>) -> windows::core::Result<Pass> {
    let mut root: Option<ID3D12RootSignature> = None;
    let mut pipeline = |part: &str, entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::host::compile(&shader_source(part, strips), entry, s!("cs_5_1"))?;
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline("KEEP", s!("keep"))?;
    let mean = pipeline("KEEP", s!("mean"))?;
    let place = pipeline("PLACE", s!("place"))?;
    let gather = pipeline("GATHER", s!("gather"))?;
    let raise = pipeline("RAISE", s!("raise"))?;
    let reflect = pipeline("REFLECT", s!("reflect_light"))?;
    let reflect_ray = pipeline("RAY_DEPTH", s!("reflect_light"))?;
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: plain heap creation and queries.
    let (views, cpu, gpu, step) = unsafe {
        let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: 2 * PAIRS,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        let cpu = views.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu = views.GetGPUDescriptorHandleForHeapStart().ptr;
        (views, cpu, gpu, device.GetDescriptorHandleIncrementSize(kind))
    };
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        place,
        gather,
        raise,
        strips,
        reflect,
        reflect_ray,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
        views,
        cpu,
        gpu,
        step,
        next: AtomicU32::new(0),
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        let strips = host.is_amd() && !std::env::var("LARP_AMBIENT_FAST")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        make(&host.device, strips, |bytes| host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes))
            .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
            .ok()
    })
    .as_ref()
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// Whether the light of a frame has been kept: the estimate has something
/// to begin with.
static KEPT: AtomicBool = AtomicBool::new(false);
/// Whether the resolve's stand-in has gathered the points once: reflections
/// take them from then on (those of the frame before, as the miss program
/// runs before the resolve) instead of gathering them again.
static GATHERED: AtomicBool = AtomicBool::new(false);

/// After the title's program of that role, in `list`: `image` is the image
/// it just wrote (in the unordered-access state), `depth` the scene's depth
/// it read ([`Role::Resolve`], [`Role::Miss`]; readable by compute). Sets the list's view
/// heap, compute root signature and pipeline of its own; false if it
/// recorded nothing.
pub(crate) fn after(list: &HostList, role: Role, image: &ID3D12Resource, depth: Option<&ID3D12Resource>) -> bool {
    let Some(pass) = pass() else {
        return false;
    };
    let (level, constant) = match (set(), role) {
        (Set::Off, _) => return false,
        // Reflections only of the estimate: the constant keeps no light.
        (Set::Constant(_), Role::Miss | Role::Radiance) => return false,
        (Set::Estimate(_), Role::Miss) => (reflect_scale(), 0.0f32),
        (Set::Estimate(level), _) => (level, 0.0f32),
        (Set::Constant(level), _) => (0.0, level),
    };
    // The estimate needs a frame's light kept first.
    if role != Role::Radiance && constant == 0.0 && !KEPT.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: live resources.
    let (of, seen) = unsafe { (image.GetDesc(), depth.map(|d| d.GetDesc())) };
    // Only the exact t331 lookup can supply a same-size depth for Miss.
    // All legacy choices are required to be twice the size of the image.
    let linear = seen.as_ref().filter(|_| role == Role::Miss).and_then(|d| ray_depth_format(d, &of));
    let depth_format = match (role, &seen) {
        (Role::Radiance, _) => None,
        (Role::Miss, _) if linear.is_some() => linear,
        (_, Some(d)) => match depth_read(d.Format) {
            Some(f) => Some(f),
            None => return false,
        },
        (_, None) => return false,
    };
    static SAID: Mutex<[u32; 3]> = Mutex::new([0; 3]);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let said = &mut said[role as usize];
        if *said < 2 || diagnostics() && *said < 12 {
            *said += 1;
            tracing::info!(
                ?role,
                width = of.Width,
                height = of.Height,
                depth_w = seen.as_ref().map(|d| d.Width),
                depth_h = seen.as_ref().map(|d| d.Height),
                depth_fmt = ?seen.as_ref().map(|d| d.Format),
                ray_depth = linear.is_some(),
                level,
                constant,
                "a stand-in for the indirect light"
            );
        }
    }
    let Some(host) = host() else {
        return false;
    };
    let pair = pass.next.fetch_add(1, Ordering::Relaxed) % PAIRS;
    let cpu = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((2 * pair + i) * pass.step) as usize };
    let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(2 * pair * pass.step) };
    let depth_view = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: depth_format.unwrap_or(DXGI_FORMAT_R32_FLOAT),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let image_view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: of.Format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let [strength, radius] = shade();
    let floats = [level, constant, strength, radius, 0.1, 0.45];
    let mut words = [0u32; 10];
    for (to, v) in words.iter_mut().zip(floats) {
        *to = v.to_bits();
    }
    let size = seen.map_or([of.Width as u32, of.Height], |d| [d.Width as u32, d.Height]);
    words[6] = size[0];
    words[7] = size[1];
    words[8] = 0.04f32.to_bits();
    words[9] = 4.0f32.to_bits();
    list.keep(&pass.views);
    list.keep(&pass.cells);
    list.keep(&pass.points);
    list.keep(image);
    if let Some(depth) = depth {
        list.keep(depth);
    }
    crate::cardzones::mark(list, 0xA3B1_E470, || "layer: the stand-in for the indirect light".into());
    let l = &list.list;
    // SAFETY: an open list; slots of our heap, the pair not reused while
    // the frames in flight can read it; the title's program has just used
    // both textures, so they are in the states these views need; buffers
    // the list keeps.
    unsafe {
        host.device.CreateShaderResourceView(depth, Some(&depth_view), cpu(0));
        host.device.CreateUnorderedAccessView(image, None::<&ID3D12Resource>, Some(&image_view), cpu(1));
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 10, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, table);
        l.SetComputeRootUnorderedAccessView(2, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(3, pass.points.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        let gather = || {
            run(&pass.place, 8, 9, 1);
            // Only gather reads every cell for every point. Keep the same
            // arithmetic and root signature across all passes of a variant.
            let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            let srv = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
            if pass.strips {
                l.ResourceBarrier(&[crate::host::transition(&pass.cells, uav, srv)]);
                l.SetComputeRootShaderResourceView(4, pass.cells.GetGPUVirtualAddress());
            }
            run(&pass.gather, GATHER_GROUPS[0], GATHER_GROUPS[1], 1);
            if pass.strips {
                l.ResourceBarrier(&[crate::host::transition(&pass.cells, srv, uav)]);
            }
        };
        match role {
            Role::Radiance => {
                run(&pass.keep, 8, 9, 1);
                run(&pass.mean, 1, 1, 1);
                KEPT.store(true, Ordering::Relaxed);
            }
            Role::Resolve => {
                if constant == 0.0 {
                    gather();
                    GATHERED.store(true, Ordering::Relaxed);
                }
                let [x, y, z] = raise_groups(of.Width as u32, of.Height, pass.strips);
                run(&pass.raise, x, y, z);
            }
            Role::Miss => {
                // The resolve's points of the frame before (its light only:
                // the depth read is this frame's); gathered here only until
                // the resolve has gathered them once.
                if !GATHERED.load(Ordering::Relaxed) {
                    gather();
                }
                let reflect = if linear.is_some() { &pass.reflect_ray } else { &pass.reflect };
                run(reflect, of.Width.div_ceil(8) as u32, of.Height.div_ceil(8), 1);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gather_covers_the_point_buffer_exactly() {
        let [x, y] = GATHER_GROUPS;
        assert!(SOURCE.contains("[numthreads(32, 2, 1)]\nvoid gather("));
        assert!(SOURCE.contains(&format!("#define PX {}\n#define PY {}\n", x * 32, y * 2)));
        assert_eq!(u64::from(x * y * 64) * 3 * 16, POINT_BYTES);
    }

    #[test]
    fn raise_strips_cover_each_column_once_including_partial_edges() {
        assert_eq!(raise_groups(1920, 1080, false), [240, 135, 1]);
        assert_eq!(raise_groups(1920, 1080, true), [8, 135, 30]);
        for width in [1, 63, 64, 65, 1366, 1919, 1920, 1921, 3840] {
            let [x, y, z] = raise_groups(width, 1081, true);
            assert_eq!(y, 136);
            let columns = (0..z).flat_map(|slice| (0..x * 8).map(move |i| slice * STRIP_WIDTH + i));
            assert!(columns.filter(|&i| i < width).eq(0..width));
        }
    }

    #[test]
    fn settings() {
        assert_eq!(parse(None), Set::Estimate(SHARE));
        assert_eq!(parse(Some("")), Set::Off);
        assert_eq!(parse(Some("off")), Set::Off);
        assert_eq!(parse(Some("0")), Set::Off);
        assert_eq!(parse(Some("0.8")), Set::Estimate(0.8));
        assert_eq!(parse(Some(" 1.8 ")), Set::Estimate(1.8));
        assert_eq!(parse(Some("constant:0.3")), Set::Constant(0.3));
        assert_eq!(parse(Some("constant:nan")), Set::Off);
    }

    #[test]
    fn ambient_off_while_host_ray_tracing_is_ready() {
        assert!(!on_with(Set::Estimate(SHARE), true));
        assert!(!on_with(Set::Constant(0.3), true));
        assert!(on_with(Set::Estimate(SHARE), false));
        assert!(!on_with(Set::Off, false));
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."), Some(Role::Resolve));
        assert_eq!(role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."), Some(Role::Radiance));
        assert_eq!(role(b"CS_TemporalResolve"), None);
        assert_eq!(role(b"..CS_RayMiss_de6b91a6_Wrapped.."), Some(Role::Miss));
        assert_eq!(role(b"..CS_RayMiss_Volumetrics_3c5d8c00_Wrapped.."), None);
        assert_eq!(role(b"..CS_ScreenProbe_RayMiss_80a88544_Wrapped.."), None);
    }

    #[test]
    fn depth_planes_are_read_as_floats() {
        assert_eq!(depth_read(DXGI_FORMAT_R32_TYPELESS), Some(DXGI_FORMAT_R32_FLOAT));
        assert_eq!(depth_read(DXGI_FORMAT_D32_FLOAT), Some(DXGI_FORMAT_R32_FLOAT));
        assert_eq!(depth_read(DXGI_FORMAT_R32G8X24_TYPELESS), Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS));
        assert_eq!(depth_read(DXGI_FORMAT_R24G8_TYPELESS), Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS));
        assert_eq!(depth_read(DXGI_FORMAT_R11G11B10_FLOAT), None);
    }

    #[test]
    fn ray_depth_matches_half_size_float_textures() {
        let mut img = D3D12_RESOURCE_DESC::default();
        img.Width = 960;
        img.Height = 540;
        img.SampleDesc.Count = 1;
        let mut d = img;
        d.Format = DXGI_FORMAT_R16_FLOAT;
        assert_eq!(ray_depth_format(&d, &img), Some(DXGI_FORMAT_R16_FLOAT));
        d.Format = DXGI_FORMAT_R32_TYPELESS;
        assert_eq!(ray_depth_format(&d, &img), Some(DXGI_FORMAT_R32_FLOAT));
        d.Format = DXGI_FORMAT_R11G11B10_FLOAT;
        assert_eq!(ray_depth_format(&d, &img), None);
        d.Format = DXGI_FORMAT_R32_FLOAT;
        d.Width = 1920;
        d.Height = 1080;
        assert_eq!(ray_depth_format(&d, &img), None);
    }

    /// The passes compile with the system's compiler and the host takes them.
    #[test]
    fn the_passes_build() {
        for (part, entry) in [
            ("KEEP", s!("keep")),
            ("KEEP", s!("mean")),
            ("PLACE", s!("place")),
            ("GATHER", s!("gather")),
            ("RAISE", s!("raise")),
            ("REFLECT", s!("reflect_light")),
            ("RAY_DEPTH", s!("reflect_light")),
        ] {
            crate::host::compile(&shader_source(part, false), entry, s!("cs_5_1")).expect(part);
            crate::host::compile(&shader_source(part, true), entry, s!("cs_5_1")).expect(part);
        }
        let Some(host) = host() else {
            return;
        };
        make(&host.device, host.is_amd(), |bytes| host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes)).expect("the passes");
    }
}
