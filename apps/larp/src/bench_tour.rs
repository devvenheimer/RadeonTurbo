//! Only the opt-in run detours the script dispatcher. No render callbacks.
//! Custom headings are radians. Auto-enter is handled by Benchmark-Tour.ps1.
use std::cell::Cell;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use larp_game::hooks::{BenchTour, Function};
use larp_loader::LoadedImage;
use windows_sys::Win32::System::{
    Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess,
};

// Approximate XY adapted from GTA VI Landmarks Data, gtadb.org and contributors
// (https://map.gtadb.org, CC BY 4.0), via Kerosene L3352/L824/L625/L2731.
// Elevated viewpoints hold Z during both phases; grounded/interior spots can
// specify `,interior`, `,engine`, or `,land` as a 5th field and an optional
// clock hour `0..=23` as a 6th field (overridden by LARP_BENCH_HOUR).
const PRESET: &str = "Ocean Beach:2023.9,337.8,9,1.57,hold,14;\
    Downtown:-323.9,-152.4,14,1.57,hold,14;\
    Grassrivers:-2670.7,-4756.1,12,0,hold,14;\
    Starfish Island:906.3,661.1,22,3.14,hold,14;\
    Jason's House:-2351.5,-5530.0,6.5,0,engine,14;\
    NINE1NINE Entry:-669.54,472.70,4.91,0,engine,23;\
    NINE1NINE Club:-675.8,499.5,3.62,2.40,engine,23";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpotMode {
    /// Elevated viewpoint: re-assert XYZ + heading every tick.
    Hold,
    /// Grounded interior: request collision, pin + activate MLO interior,
    /// hold only until interior is ready (min 1.5s, max 4s), then release onto
    /// the floor and trigger INSTANTLY_FILL_PED_POPULATION.
    Interior,
    /// Engine streamed teleport: call START_PLAYER_TELEPORT once, wait for
    /// completion, pin interior if present, and fill ped population.
    Engine,
    /// Grounded exterior/interior: request collision, hold for 2s, release onto
    /// ground, and fill ped population.
    Land,
}

impl SpotMode {
    fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hold" => Ok(Self::Hold),
            "interior" => Ok(Self::Interior),
            "engine" => Ok(Self::Engine),
            "land" => Ok(Self::Land),
            other => anyhow::bail!("invalid spot mode {other:?}"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Interior => "interior",
            Self::Engine => "engine",
            Self::Land => "land",
        }
    }
}

#[derive(Debug, Clone)]
struct Spot {
    name: String,
    xyz: [f32; 3],
    heading: f32,
    mode: SpotMode,
    hour: Option<i32>,
}

fn parse(spec: &str) -> Result<Vec<Spot>> {
    let spec = spec.trim();
    if spec.is_empty() || spec == "0" || spec.eq_ignore_ascii_case("off") {
        return Ok(Vec::new());
    }
    let route = if spec == "1" { PRESET } else { spec };
    route
        .split(';')
        .map(|item| {
            let (name, values) = item
                .split_once(':')
                .context("expected name:x,y,z,heading[,mode]")?;
            let name = name.trim();
            ensure!(
                !name.is_empty()
                    && name.len() <= 96
                    && !name.contains(['"', '\\'])
                    && !name.chars().any(char::is_control),
                "invalid spot name"
            );
            let mut values = values.split(',');
            let mut next = || -> Result<f32> {
                let v = values
                    .next()
                    .context("missing coordinate or heading")?
                    .trim()
                    .parse::<f32>()?;
                ensure!(
                    v.is_finite() && v.abs() <= 80_000.,
                    "invalid coordinate or heading"
                );
                Ok(v)
            };
            let xyz = [next()?, next()?, next()?];
            let heading = next()?;
            let mode = match values.next() {
                Some(m) => SpotMode::parse(m)?,
                None => SpotMode::Hold,
            };
            let hour = match values.next() {
                Some(h) => {
                    let h: i32 = h.trim().parse().context("invalid spot clock hour")?;
                    ensure!((0..=23).contains(&h), "spot clock hour out of range 0..=23");
                    Some(h)
                }
                None => None,
            };
            ensure!(values.next().is_none(), "too many coordinates");
            Ok(Spot {
                name: name.to_owned(),
                xyz,
                heading,
                mode,
                hour,
            })
        })
        .collect()
}

fn seconds(key: &str, default: u64, min: u64) -> Result<Duration> {
    let n = match std::env::var(key) {
        Ok(v) => v.trim().parse().with_context(|| format!("invalid {key}"))?,
        Err(_) => default,
    };
    ensure!((min..=86_400).contains(&n), "out of range {key}");
    Ok(Duration::from_secs(n))
}

fn parse_optional_hour() -> Result<Option<i32>> {
    let Ok(v) = std::env::var("LARP_BENCH_HOUR") else {
        return Ok(None);
    };
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    let h: i32 = v.parse().context("invalid LARP_BENCH_HOUR")?;
    ensure!((0..=23).contains(&h), "LARP_BENCH_HOUR out of range 0..=23");
    Ok(Some(h))
}

fn parse_engine_flags() -> Result<[bool; 5]> {
    let Ok(v) = std::env::var("LARP_BENCH_ENGINE_FLAGS") else {
        // Default: all false so interiors keep their exact Z instead of snapping to the roof.
        return Ok([false, false, false, false, false]);
    };
    let parts: Vec<&str> = v.split(',').map(str::trim).collect();
    ensure!(parts.len() == 5, "LARP_BENCH_ENGINE_FLAGS needs 5 comma-separated 0/1 flags");
    let mut out = [false; 5];
    for (i, p) in parts.iter().enumerate() {
        out[i] = match *p {
            "0" | "false" => false,
            "1" | "true" => true,
            _ => anyhow::bail!("invalid flag {p:?} in LARP_BENCH_ENGINE_FLAGS"),
        };
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Phase {
    Waiting,
    Settling,
    Measuring,
    Done,
}

#[derive(Debug)]
enum AdvanceEvent {
    Idle,
    Entered(usize),
    MeasureStarted(usize),
    Continue(usize),
    Finished,
}

struct Tour {
    spots: Vec<Spot>,
    settle: Duration,
    measure: Duration,
    exit: bool,
    index: usize,
    phase: Phase,
    since: Instant,
    player: usize,
}

impl Tour {
    // The player appears before the initial scene finishes loading.
    // Require one continuous stretch with the same valid story character.
    fn advance(&mut self, now: Instant, player: usize, crowd_ready: bool) -> AdvanceEvent {
        if self.phase == Phase::Done {
            return AdvanceEvent::Idle;
        }
        if self.player != player {
            if self.phase != Phase::Waiting {
                tracing::warn!("BENCH_TOUR disabled player changed during run");
                self.phase = Phase::Done;
                return AdvanceEvent::Idle;
            }
            self.player = player;
            self.since = now;
            if player != 0 {
                tracing::info!("BENCH_TOUR player_ready");
            }
        }
        let elapsed = now.duration_since(self.since);
        match self.phase {
            Phase::Waiting if player == 0 || elapsed < Duration::from_secs(12) => {
                AdvanceEvent::Idle
            }
            Phase::Waiting => {
                self.enter(now);
                AdvanceEvent::Entered(self.index)
            }
            Phase::Settling
                if (elapsed >= self.settle && crowd_ready)
                    || elapsed >= self.settle.max(Duration::from_secs(24)) =>
            {
                self.phase = Phase::Measuring;
                self.since = now;
                tracing::info!(
                    "BENCH_TOUR spot_measure_start idx={} name={:?}",
                    self.index + 1,
                    self.spots[self.index].name
                );
                AdvanceEvent::MeasureStarted(self.index)
            }
            Phase::Measuring if elapsed >= self.measure => {
                tracing::info!(
                    "BENCH_TOUR spot_measure_end idx={} name={:?}",
                    self.index + 1,
                    self.spots[self.index].name
                );
                self.index += 1;
                if self.index == self.spots.len() {
                    self.phase = Phase::Done;
                    tracing::info!("BENCH_TOUR complete spots={}", self.index);
                    return AdvanceEvent::Finished;
                }
                self.enter(now);
                AdvanceEvent::Entered(self.index)
            }
            _ => AdvanceEvent::Continue(self.index),
        }
    }

    fn enter(&mut self, now: Instant) {
        self.phase = Phase::Settling;
        self.since = now;
        let spot = &self.spots[self.index];
        let [x, y, z] = spot.xyz;
        tracing::info!(
            "BENCH_TOUR spot_enter idx={} name={:?} x={x} y={y} z={z} heading={} mode={}",
            self.index + 1,
            spot.name,
            spot.heading,
            spot.mode.as_str()
        );
    }
}

#[repr(C, align(16))]
struct Position([f32; 4]);
type Teleport = unsafe extern "C" fn(usize, *const Position, f32, u8, u8, u8, u8);
type Script = unsafe extern "C" fn(usize, usize, u32, usize, usize, u32) -> i64;

#[repr(C)]
struct ViNativeContext {
    args: *mut u64,
    ret: *mut u64,
    arg_count: u32,
    ret_count: u32,
}
type NativeHandler = unsafe extern "C" fn(*mut ViNativeContext);

#[derive(Clone, Copy)]
struct NativeCalls {
    start_player_teleport: NativeHandler,
    is_player_teleport_active: NativeHandler,
    stop_player_teleport: NativeHandler,
    request_collision_at_coord: NativeHandler,
    get_interior_at_coords: NativeHandler,
    pin_interior_in_memory: NativeHandler,
    unpin_interior: NativeHandler,
    set_interior_active: NativeHandler,
    is_interior_ready: NativeHandler,
    get_interior_from_primary_view: NativeHandler,
    instantly_fill_ped_population: NativeHandler,
    is_instantly_fill_ped_population_finished: NativeHandler,
    get_clock_hours: NativeHandler,
    set_clock_time: NativeHandler,
    cut_gameplay_cam_relative: NativeHandler,
}

impl NativeCalls {
    unsafe fn from_base(base: usize, sites: &BenchTour) -> Self {
        let f = |func: Function| -> NativeHandler {
            // SAFETY: every native handler prologue is verified before installation.
            unsafe { std::mem::transmute::<usize, NativeHandler>(base + func.rva) }
        };
        let n = &sites.natives;
        Self {
            start_player_teleport: f(n.start_player_teleport),
            is_player_teleport_active: f(n.is_player_teleport_active),
            stop_player_teleport: f(n.stop_player_teleport),
            request_collision_at_coord: f(n.request_collision_at_coord),
            get_interior_at_coords: f(n.get_interior_at_coords),
            pin_interior_in_memory: f(n.pin_interior_in_memory),
            unpin_interior: f(n.unpin_interior),
            set_interior_active: f(n.set_interior_active),
            is_interior_ready: f(n.is_interior_ready),
            get_interior_from_primary_view: f(n.get_interior_from_primary_view),
            instantly_fill_ped_population: f(n.instantly_fill_ped_population),
            is_instantly_fill_ped_population_finished: f(n.is_instantly_fill_ped_population_finished),
            get_clock_hours: f(n.get_clock_hours),
            set_clock_time: f(n.set_clock_time),
            cut_gameplay_cam_relative: f(n.cut_gameplay_cam_relative),
        }
    }

    unsafe fn invoke(&self, handler: NativeHandler, args: &[u64], ret_count: u32) -> u64 {
        let mut arg_buf = [0u64; 12];
        let mut ret_buf = [0u64; 4];
        arg_buf[..args.len()].copy_from_slice(args);
        let mut ctx = ViNativeContext {
            args: arg_buf.as_mut_ptr(),
            ret: ret_buf.as_mut_ptr(),
            arg_count: args.len() as u32,
            ret_count,
        };
        unsafe { handler(&mut ctx) };
        ret_buf[0]
    }

    fn pack_vec3(xyz: [f32; 3]) -> [u64; 2] {
        let xy = (xyz[0].to_bits() as u64) | ((xyz[1].to_bits() as u64) << 32);
        let z0 = xyz[2].to_bits() as u64;
        [xy, z0]
    }

    unsafe fn get_clock_hours(&self) -> i32 {
        unsafe { self.invoke(self.get_clock_hours, &[], 1) as i32 }
    }

    unsafe fn set_clock_time(&self, hour: i32, minute: i32, second: i32, notify: bool) {
        let args = [hour as u64, minute as u64, second as u64, notify as u64];
        unsafe { self.invoke(self.set_clock_time, &args, 0) };
    }

    unsafe fn request_collision_at_coord(&self, xyz: [f32; 3]) {
        let v = Self::pack_vec3(xyz);
        unsafe { self.invoke(self.request_collision_at_coord, &v, 0) };
    }

    unsafe fn get_interior_at_coords(&self, xyz: [f32; 3]) -> i32 {
        let v = Self::pack_vec3(xyz);
        unsafe { self.invoke(self.get_interior_at_coords, &v, 1) as i32 }
    }

    unsafe fn pin_interior_in_memory(&self, interior: i32) {
        unsafe { self.invoke(self.pin_interior_in_memory, &[interior as u64], 0) };
    }

    unsafe fn unpin_interior(&self, interior: i32) {
        unsafe { self.invoke(self.unpin_interior, &[interior as u64], 0) };
    }

    unsafe fn set_interior_active(&self, interior: i32, active: bool) {
        unsafe { self.invoke(self.set_interior_active, &[interior as u64, active as u64], 0) };
    }

    unsafe fn is_interior_ready(&self, interior: i32) -> bool {
        unsafe { self.invoke(self.is_interior_ready, &[interior as u64], 1) != 0 }
    }

    unsafe fn get_interior_from_primary_view(&self) -> i32 {
        unsafe { self.invoke(self.get_interior_from_primary_view, &[], 1) as i32 }
    }

    unsafe fn start_player_teleport(&self, xyz: [f32; 3], heading: f32, flags: [bool; 5]) {
        let v = Self::pack_vec3(xyz);
        let args = [
            0u64, // player index 0
            v[0],
            v[1],
            heading.to_bits() as u64,
            flags[0] as u64,
            flags[1] as u64,
            flags[2] as u64,
            flags[3] as u64,
            flags[4] as u64,
        ];
        unsafe { self.invoke(self.start_player_teleport, &args, 0) };
    }

    unsafe fn is_player_teleport_active(&self) -> bool {
        unsafe { self.invoke(self.is_player_teleport_active, &[], 1) != 0 }
    }

    unsafe fn stop_player_teleport(&self) {
        unsafe { self.invoke(self.stop_player_teleport, &[], 0) };
    }

    unsafe fn instantly_fill_ped_population(&self) {
        unsafe { self.invoke(self.instantly_fill_ped_population, &[], 0) };
    }

    unsafe fn is_instantly_fill_ped_population_finished(&self) -> bool {
        unsafe { self.invoke(self.is_instantly_fill_ped_population_finished, &[], 1) != 0 }
    }

    unsafe fn cut_gameplay_cam_relative(&self, heading: f32, pitch: f32) {
        let args = [heading.to_bits() as u64, pitch.to_bits() as u64];
        unsafe { self.invoke(self.cut_gameplay_cam_relative, &args, 0) };
    }
}

struct SpotState {
    entered_at: Instant,
    last_log: Instant,
    pinned_interior: i32,
    interior_ready: bool,
    released: bool,
    cam_snapped: bool,
    engine_started: bool,
    engine_finished: bool,
    engine_done_at: Option<Instant>,
    last_fill_at: Option<Instant>,
    fill_triggered: bool,
    fill_count: u32,
}

impl SpotState {
    fn new(now: Instant) -> Self {
        Self {
            entered_at: now,
            last_log: now - Duration::from_secs(10),
            pinned_interior: 0,
            interior_ready: false,
            released: false,
            cam_snapped: false,
            engine_started: false,
            engine_finished: false,
            engine_done_at: None,
            last_fill_at: None,
            fill_triggered: false,
            fill_count: 0,
        }
    }
}

struct Runtime {
    sites: BenchTour,
    base: usize,
    teleport: Teleport,
    natives: NativeCalls,
    force_hour: Option<i32>,
    hour_applied: bool,
    fill_peds: bool,
    engine_flags: [bool; 5],
    spot_state: Option<SpotState>,
    next: Instant,
    tour: Tour,
}

static TOUR: OnceLock<Mutex<Runtime>> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
thread_local! { static ACTIVE: Cell<bool> = const { Cell::new(false) }; }

// A stale/unmapped pointer must fail the read, not fault the script thread.
fn read<const N: usize>(address: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    // SAFETY: local process pseudo-handle, N writable bytes, no Rust references
    // to mutable title data. Windows validates the entire source range.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as _,
            bytes.as_mut_ptr().cast(),
            N,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(bytes)
}

fn pointer(address: usize) -> Option<usize> {
    let p = usize::from_ne_bytes(read(address)?);
    (p > 0x10000 && p < 0x0000_8000_0000_0000 && p.is_multiple_of(8)).then_some(p)
}

impl Runtime {
    fn unpin_previous(&mut self) {
        if let Some(prev) = self.spot_state.take() {
            if prev.pinned_interior != 0 {
                unsafe { self.natives.unpin_interior(prev.pinned_interior) };
            }
            if prev.engine_started && !prev.engine_finished {
                unsafe { self.natives.stop_player_teleport() };
            }
        }
    }

    fn apply_clock_if_needed(&mut self, spot_hour: Option<i32>) {
        if let Some(hour) = self.force_hour.or(spot_hour) {
            let before = unsafe { self.natives.get_clock_hours() };
            if before != hour {
                unsafe { self.natives.set_clock_time(hour, 0, 0, true) };
                let after = unsafe { self.natives.get_clock_hours() };
                tracing::info!("BENCH_TOUR clock changed before={before} after={after}");
            }
            self.hour_applied = true;
        }
    }

    fn ped_pool_count(&self) -> u32 {
        pointer(self.base + self.sites.ped_pool)
            .and_then(|pool| read::<4>(pool + 0x10).map(u32::from_le_bytes))
            .unwrap_or(0)
    }

    fn snap_cam(&self) {
        let yaw = std::env::var("LARP_BENCH_CAM_YAW")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        let pitch = std::env::var("LARP_BENCH_CAM_PITCH")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        unsafe { self.natives.cut_gameplay_cam_relative(yaw, pitch) };
    }

    fn step_spot(&mut self, now: Instant, player: usize, spot_idx: usize, fresh: bool) {
        let spot = self.tour.spots[spot_idx].clone();
        if fresh {
            self.unpin_previous();
            self.apply_clock_if_needed(spot.hour);
            self.spot_state = Some(SpotState::new(now));
            let hour = unsafe { self.natives.get_clock_hours() };
            let interior = unsafe { self.natives.get_interior_at_coords(spot.xyz) };
            let view_int = unsafe { self.natives.get_interior_from_primary_view() };
            let peds = self.ped_pool_count();
            tracing::info!(
                "BENCH_TOUR spot_diag idx={} name={:?} mode={} clock_hour={} interior_at_coords={} view_interior={} peds={}",
                spot_idx + 1,
                spot.name,
                spot.mode.as_str(),
                hour,
                interior,
                view_int,
                peds
            );
        }

        let pos = Position([spot.xyz[0], spot.xyz[1], spot.xyz[2], 0.]);
        match spot.mode {
            SpotMode::Hold => {
                // SAFETY: signature and build checked before installation, live
                // player on the story tick, finite values, aligned four-vector.
                unsafe { (self.teleport)(player, &pos, spot.heading, 1, 1, 1, 1) };
                let mut do_snap = false;
                if let Some(st) = self.spot_state.as_mut() {
                    if !st.cam_snapped && now.duration_since(st.entered_at) >= Duration::from_millis(200) {
                        st.cam_snapped = true;
                        do_snap = true;
                    }
                }
                if do_snap {
                    self.snap_cam();
                }
            }
            SpotMode::Interior => {
                let mut do_snap = false;
                let st = self.spot_state.as_mut().unwrap();
                let elapsed = now.duration_since(st.entered_at);
                unsafe { self.natives.request_collision_at_coord(spot.xyz) };

                if st.pinned_interior == 0 {
                    let id = unsafe { self.natives.get_interior_at_coords(spot.xyz) };
                    if id != 0 {
                        unsafe {
                            self.natives.pin_interior_in_memory(id);
                            self.natives.set_interior_active(id, true);
                        }
                        st.pinned_interior = id;
                        tracing::info!(
                            "BENCH_TOUR interior_pinned name={:?} interior_id={id}",
                            spot.name
                        );
                    }
                }
                if st.pinned_interior != 0 && !st.interior_ready {
                    st.interior_ready = unsafe { self.natives.is_interior_ready(st.pinned_interior) };
                }

                // Hold only while MLO + floor collision stream in (min 1.5s, max 4.0s),
                // then release so the player stands naturally on the club floor.
                let should_release =
                    (st.interior_ready && elapsed >= Duration::from_millis(1500))
                        || elapsed >= Duration::from_secs(4);
                if !st.released {
                    unsafe { (self.teleport)(player, &pos, spot.heading, 1, 1, 1, 1) };
                    if should_release {
                        st.released = true;
                        do_snap = true;
                        tracing::info!(
                            "BENCH_TOUR interior_released name={:?} elapsed_ms={} interior_id={} ready={}",
                            spot.name,
                            elapsed.as_millis(),
                            st.pinned_interior,
                            st.interior_ready
                        );
                    }
                }

                if st.released && self.fill_peds && !st.fill_triggered {
                    unsafe { self.natives.instantly_fill_ped_population() };
                    st.fill_triggered = true;
                    st.fill_count += 1;
                    tracing::info!(
                        "BENCH_TOUR fill_ped_population name={:?} count={}",
                        spot.name,
                        st.fill_count
                    );
                }

                if now.duration_since(st.last_log) >= Duration::from_secs(2) {
                    st.last_log = now;
                    let view_int = unsafe { self.natives.get_interior_from_primary_view() };
                    let fill_done = unsafe { self.natives.is_instantly_fill_ped_population_finished() };
                    let hour = unsafe { self.natives.get_clock_hours() };
                    let pinned = st.pinned_interior;
                    let ready = st.interior_ready;
                    let released = st.released;
                    let peds = self.ped_pool_count();
                    tracing::info!(
                        "BENCH_TOUR state name={:?} t_ms={} hour={} int={} view_int={} ready={} released={} fill_done={} peds={}",
                        spot.name,
                        elapsed.as_millis(),
                        hour,
                        pinned,
                        view_int,
                        ready,
                        released,
                        fill_done,
                        peds
                    );
                }
                if do_snap {
                    self.snap_cam();
                }
            }
            SpotMode::Engine => {
                let mut do_snap = false;
                let st = self.spot_state.as_mut().unwrap();
                let elapsed = now.duration_since(st.entered_at);
                unsafe { self.natives.request_collision_at_coord(spot.xyz) };

                if !st.engine_started {
                    let id = unsafe { self.natives.get_interior_at_coords(spot.xyz) };
                    if id != 0 {
                        unsafe {
                            self.natives.pin_interior_in_memory(id);
                            self.natives.set_interior_active(id, true);
                        }
                        st.pinned_interior = id;
                    }
                    unsafe {
                        self.natives
                            .start_player_teleport(spot.xyz, spot.heading, self.engine_flags);
                    }
                    st.engine_started = true;
                    tracing::info!(
                        "BENCH_TOUR engine_tp_started name={:?} flags={:?} interior_id={}",
                        spot.name,
                        self.engine_flags,
                        st.pinned_interior
                    );
                } else if !st.engine_finished {
                    let active = unsafe { self.natives.is_player_teleport_active() };
                    let view_int = unsafe { self.natives.get_interior_from_primary_view() };
                    let ready_now = st.pinned_interior != 0
                        && unsafe { self.natives.is_interior_ready(st.pinned_interior) };
                    let interior_attached = st.pinned_interior != 0
                        && view_int == st.pinned_interior
                        && ready_now
                        && elapsed >= Duration::from_millis(3000);
                    if !active || interior_attached || elapsed >= Duration::from_secs(12) {
                        if active {
                            unsafe { self.natives.stop_player_teleport() };
                            if !interior_attached {
                                tracing::warn!("BENCH_TOUR engine_tp_timeout name={:?}", spot.name);
                            }
                        }
                        st.engine_finished = true;
                        st.engine_done_at = Some(now);
                        do_snap = true;
                        let id = unsafe { self.natives.get_interior_at_coords(spot.xyz) };
                        if id != 0 && st.pinned_interior == 0 {
                            unsafe {
                                self.natives.pin_interior_in_memory(id);
                                self.natives.set_interior_active(id, true);
                            }
                            st.pinned_interior = id;
                        }
                        if st.pinned_interior != 0 {
                            st.interior_ready =
                                unsafe { self.natives.is_interior_ready(st.pinned_interior) };
                        }
                        tracing::info!(
                            "BENCH_TOUR engine_tp_done name={:?} elapsed_ms={} int={} view_int={} ready={}",
                            spot.name,
                            elapsed.as_millis(),
                            st.pinned_interior,
                            view_int,
                            st.interior_ready
                        );
                    }
                }

                // Wait 500ms after STOP_PLAYER_TELEPORT teardown before filling ped population,
                // and retry up to 4 times if an interior is still under-populated (<150 peds).
                if st.engine_finished && self.fill_peds {
                    let since_done = st
                        .engine_done_at
                        .map(|t| now.duration_since(t))
                        .unwrap_or_default();
                    let fill_done =
                        unsafe { self.natives.is_instantly_fill_ped_population_finished() };
                    let since_last_fill = st
                        .last_fill_at
                        .map(|t| now.duration_since(t))
                        .unwrap_or_else(|| Duration::from_secs(99));
                    let peds_now = pointer(self.base + self.sites.ped_pool)
                        .and_then(|pool| read::<4>(pool + 0x10).map(u32::from_le_bytes))
                        .unwrap_or(0);
                    let first_fill = !st.fill_triggered && since_done >= Duration::from_millis(500);
                    let retry_fill = st.fill_triggered
                        && st.fill_count < 4
                        && st.pinned_interior != 0
                        && peds_now < 150
                        && ((fill_done && since_last_fill >= Duration::from_secs(2))
                            || since_last_fill >= Duration::from_secs(6));
                    if first_fill || retry_fill {
                        unsafe { self.natives.instantly_fill_ped_population() };
                        st.fill_triggered = true;
                        st.fill_count += 1;
                        st.last_fill_at = Some(now);
                        // A retry can turn the camera back toward the wall in the club.
                        do_snap = true;
                        tracing::info!(
                            "BENCH_TOUR fill_ped_population name={:?} count={} peds={}",
                            spot.name,
                            st.fill_count,
                            peds_now
                        );
                    }
                }

                if now.duration_since(st.last_log) >= Duration::from_secs(2) {
                    st.last_log = now;
                    let view_int = unsafe { self.natives.get_interior_from_primary_view() };
                    let fill_done = unsafe { self.natives.is_instantly_fill_ped_population_finished() };
                    let active = unsafe { self.natives.is_player_teleport_active() };
                    let hour = unsafe { self.natives.get_clock_hours() };
                    let tp_done = st.engine_finished;
                    let pinned = st.pinned_interior;
                    let ready = st.interior_ready;
                    let peds = self.ped_pool_count();
                    tracing::info!(
                        "BENCH_TOUR state name={:?} t_ms={} hour={} tp_active={} tp_done={} int={} view_int={} ready={} fill_done={} peds={}",
                        spot.name,
                        elapsed.as_millis(),
                        hour,
                        active,
                        tp_done,
                        pinned,
                        view_int,
                        ready,
                        fill_done,
                        peds
                    );
                }
                if do_snap {
                    self.snap_cam();
                }
            }
            SpotMode::Land => {
                let mut do_snap = false;
                let st = self.spot_state.as_mut().unwrap();
                let elapsed = now.duration_since(st.entered_at);
                unsafe { self.natives.request_collision_at_coord(spot.xyz) };
                if !st.released {
                    unsafe { (self.teleport)(player, &pos, spot.heading, 1, 1, 1, 1) };
                    if elapsed >= Duration::from_secs(2) {
                        st.released = true;
                        do_snap = true;
                        tracing::info!("BENCH_TOUR land_released name={:?}", spot.name);
                    }
                }
                if st.released && self.fill_peds && !st.fill_triggered {
                    unsafe { self.natives.instantly_fill_ped_population() };
                    st.fill_triggered = true;
                    st.fill_count += 1;
                    tracing::info!(
                        "BENCH_TOUR fill_ped_population name={:?} count={}",
                        spot.name,
                        st.fill_count
                    );
                }
                if do_snap {
                    self.snap_cam();
                }
            }
        }
    }

    fn is_crowd_ready(&self) -> bool {
        if self.tour.phase != Phase::Settling {
            return true;
        }
        let Some(spot) = self.tour.spots.get(self.tour.index) else {
            return true;
        };
        if spot.mode != SpotMode::Engine {
            return true;
        }
        let Some(st) = self.spot_state.as_ref() else {
            return false;
        };
        if !st.engine_finished {
            return false;
        }
        if st.pinned_interior != 0 {
            let view_int = unsafe { self.natives.get_interior_from_primary_view() };
            if view_int == st.pinned_interior {
                let fill_done =
                    unsafe { self.natives.is_instantly_fill_ped_population_finished() };
                let peds = self.ped_pool_count();
                return st.fill_triggered && fill_done && peds >= 150;
            }
        }
        true
    }

    fn tick(&mut self, thread: usize) {
        let now = Instant::now();
        if self.tour.phase == Phase::Done || now < self.next {
            return;
        }
        // The dispatcher also runs on workers. Only a returning outer call
        // with the main story program as its root may move the player.
        let Some(root) = thread.checked_add(self.sites.thread_root).and_then(pointer) else {
            return;
        };
        if read(root + self.sites.program_hash).map(u32::from_le_bytes) != Some(self.sites.story) {
            return;
        }
        self.next = now + Duration::from_millis(65);
        let player = pointer(self.base + self.sites.player)
            .filter(|&p| pointer(p).is_some())
            .unwrap_or(0);
        let crowd_ready = self.is_crowd_ready();
        match self.tour.advance(now, player, crowd_ready) {
            AdvanceEvent::Idle => {}
            AdvanceEvent::Entered(idx) => self.step_spot(now, player, idx, true),
            AdvanceEvent::MeasureStarted(idx) => {
                self.step_spot(now, player, idx, false);
                self.snap_cam();
            }
            AdvanceEvent::Continue(idx) => self.step_spot(now, player, idx, false),
            AdvanceEvent::Finished => {
                self.unpin_previous();
                if self.tour.exit {
                    larp_hle::modules::gameinput::shutdown();
                    larp_gpu::pipeline::save_pipeline_cache();
                    let _ = std::io::stderr().flush();
                    let _ = std::io::stdout().flush();
                    std::process::exit(0);
                }
            }
        }
    }
}

extern "C" fn dispatch(
    thread: usize,
    function: usize,
    count: u32,
    args: usize,
    ret: usize,
    returns: u32,
) -> i64 {
    let nested = ACTIVE.replace(true);
    // SAFETY: detour publishes its trampoline before the title starts.
    let result = unsafe {
        let original: Script = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
        original(thread, function, count, args, ret, returns)
    };
    if !nested {
        if let Some(mut runtime) = TOUR.get().and_then(|t| t.try_lock().ok()) {
            runtime.tick(thread);
        }
        ACTIVE.set(false);
    }
    result
}

/// # Safety
/// The loaded image must match the supplied digest and remain mapped for
/// the process lifetime. Call once before starting any title thread.
pub unsafe fn install(hash: &str, image: &LoadedImage) {
    let Ok(spec) = std::env::var("LARP_BENCH_TOUR") else {
        return;
    };
    // SAFETY: forwarded from the caller.
    if let Err(error) = unsafe { configure(hash, image, &spec) } {
        tracing::warn!("BENCH_TOUR disabled {error:#}");
    }
}

unsafe fn configure(hash: &str, image: &LoadedImage, spec: &str) -> Result<()> {
    let mut spots = parse(spec)?;
    if spots.is_empty() {
        return Ok(());
    }
    if let Ok(global_mode) = std::env::var("LARP_BENCH_TELEPORT_MODE") {
        let global_mode = global_mode.trim();
        if !global_mode.is_empty() {
            let m = SpotMode::parse(global_mode)?;
            for s in &mut spots {
                s.mode = m;
            }
        }
    }
    let settle = seconds("LARP_BENCH_SETTLE_S", 8, 0)?;
    let measure = seconds("LARP_BENCH_MEASURE_S", 16, 1)?;
    let exit = !std::env::var("LARP_BENCH_EXIT")
        .is_ok_and(|v| v.trim() == "0" || v.trim().eq_ignore_ascii_case("off"));
    let force_hour = parse_optional_hour()?;
    let fill_peds = !std::env::var("LARP_BENCH_FILL_PEDS")
        .is_ok_and(|v| v.trim() == "0" || v.trim().eq_ignore_ascii_case("off"));
    let engine_flags = parse_engine_flags()?;
    let sites = larp_game::hooks::hooks(hash)
        .and_then(|h| h.bench_tour)
        .context("unsupported title digest")?;
    let signature = |site: Function| -> Result<&[u8]> {
        let address = image.code_address(site.rva as u32)?;
        image.code_address((site.rva + site.entry.len() - 1) as u32)?;
        // SAFETY: whole entry in mapped code of this build before it runs.
        Ok(unsafe { std::slice::from_raw_parts(address as *const u8, site.entry.len()) })
    };
    sites
        .verify(
            signature(sites.script)?,
            signature(sites.teleport)?,
            signature(sites.find_player)?,
        )
        .map_err(anyhow::Error::msg)?;
    for (name, func) in sites.natives.all() {
        ensure!(
            signature(func)? == func.entry,
            "{name} native handler signature mismatch"
        );
    }
    let base = image.base();
    ensure!(
        read::<8>(base + sites.player).is_some(),
        "unreadable player slot"
    );
    // SAFETY: verified prologue and digest bind this build's function ABI.
    let teleport = unsafe { std::mem::transmute::<usize, Teleport>(base + sites.teleport.rva) };
    let natives = unsafe { NativeCalls::from_base(base, &sites) };
    let count = spots.len();
    let now = Instant::now();
    let tour = Tour {
        spots,
        settle,
        measure,
        exit,
        index: 0,
        phase: Phase::Waiting,
        since: now,
        player: 0,
    };
    let runtime = Runtime {
        sites,
        base,
        teleport,
        natives,
        force_hour,
        hour_applied: false,
        fill_peds,
        engine_flags,
        spot_state: None,
        next: now,
        tour,
    };
    ensure!(TOUR.set(Mutex::new(runtime)).is_ok(), "already installed");
    let f = sites.script;
    // SAFETY: these complete instructions have no relative operands, the
    // callback matches the title ABI and no title thread is running.
    unsafe {
        larp_loader::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            dispatch as *const () as usize,
            &ORIGINAL,
        )
    }?;
    tracing::info!(
        "BENCH_TOUR ready spots={count} settle_s={} measure_s={}",
        settle.as_secs(),
        measure.as_secs()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_and_coordinates() {
        for spec in ["", "0", " OFF "] {
            assert!(parse(spec).unwrap().is_empty());
        }
        let preset = parse("1").unwrap();
        assert_eq!(preset.len(), 7);
        assert_eq!(preset[0].hour, Some(14));
        assert_eq!(preset[4].name, "Jason's House");
        assert_eq!(preset[4].mode, SpotMode::Engine);
        assert_eq!(preset[4].hour, Some(14));
        assert_eq!(preset[5].mode, SpotMode::Engine);
        assert_eq!(preset[5].hour, Some(23));
        assert_eq!(preset[6].mode, SpotMode::Engine);
        assert_eq!(preset[6].hour, Some(23));
        let spots = parse("A:1,2,3,0;B B:-4,5,6,1.5,engine,14").unwrap();
        assert_eq!(spots[0].mode, SpotMode::Hold);
        assert_eq!(spots[0].hour, None);
        assert_eq!(spots[1].xyz, [-4., 5., 6.]);
        assert_eq!(spots[1].heading, 1.5);
        assert_eq!(spots[1].mode, SpotMode::Engine);
        assert_eq!(spots[1].hour, Some(14));
        for bad in [
            "bad",
            ":1,2,3,4",
            "a:1,2,3",
            "a:1,2,3,4,5",
            "a:1,2,3,4,bogus",
            "a:1,2,3,4,hold,extra",
            "a:1,2,3,4,hold,24",
            "a:1,2,3,4,hold,14,extra",
            "a:inf,1,1,1",
            "a:1,2,3,NaN",
            "a:80001,0,0,0",
            "a\nb:0,0,0,0",
            "a:0,0,0,0;bad",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn settle_measure_hold_and_stop() {
        let start = Instant::now();
        let at = |n| start + Duration::from_secs(n);
        let mut tour = Tour {
            spots: parse("a:1,2,3,0;b:4,5,6,0").unwrap(),
            settle: Duration::from_secs(8),
            measure: Duration::from_secs(16),
            exit: false,
            index: 0,
            phase: Phase::Waiting,
            since: start,
            player: 0,
        };
        assert!(matches!(tour.advance(at(0), 0, true), AdvanceEvent::Idle));
        assert!(matches!(tour.advance(at(1), 1, true), AdvanceEvent::Idle));
        assert!(matches!(tour.advance(at(12), 1, true), AdvanceEvent::Idle));
        assert!(matches!(tour.advance(at(13), 1, true), AdvanceEvent::Entered(0)));
        assert_eq!(tour.phase, Phase::Settling);
        assert!(matches!(tour.advance(at(21), 1, true), AdvanceEvent::MeasureStarted(0)));
        assert_eq!(tour.phase, Phase::Measuring);
        assert!(matches!(tour.advance(at(22), 1, true), AdvanceEvent::Continue(0)));
        assert!(matches!(tour.advance(at(37), 1, true), AdvanceEvent::Entered(1)));
        assert_eq!(tour.phase, Phase::Settling);
        assert!(matches!(tour.advance(at(45), 1, true), AdvanceEvent::MeasureStarted(1)));
        assert!(matches!(tour.advance(at(61), 1, true), AdvanceEvent::Finished));
        assert_eq!(tour.phase, Phase::Done);
        assert!(matches!(tour.advance(at(90), 1, true), AdvanceEvent::Idle));
    }
}
