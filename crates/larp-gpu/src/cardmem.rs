//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), which the
//!   title then streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

pub(crate) mod placeline;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
    /// Whether the card is a small one ([`small_card`]): fixed for the
    /// session, unlike the budget.
    pub(crate) small: bool,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a sixteenth of
    /// it, at least [`MARGIN_LEAST`].
    pub(crate) fn target(&self) -> u64 {
        self.budget.saturating_sub((self.budget / 16).max(MARGIN_LEAST))
    }

    // Let trimming and placement act first. Only the title's band changes
    // get the extra 64 MiB, never the pager, heaps or copy placement.
    fn thin_at(&self) -> u64 {
        self.target().saturating_add(PRESSURE_GAP).min(self.budget.saturating_sub(MARGIN_LEAST))
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`]; on a
    /// small card ([`small_card`]), a thirty-second, from
    /// [`RESERVE_LEAST_SMALL`]: there the sixteenth (326 MB of a 6 GB laptop
    /// card's 5229 MB) stood free beside a stream pool that stood full.
    pub(crate) fn reserve(&self) -> u64 {
        reserve_for(self.budget, self.small)
    }
}

/// The free space the streamed textures' heaps are held at for a card's
/// `budget` ([`Figures::reserve`]). Which fraction is taken goes by `small`,
/// which does not move in a session: the budget does (other programs take
/// and give back the card's memory), and a class taken from it would halve
/// or double the reserve each time the budget crossed the line.
fn reserve_for(budget: u64, small: bool) -> u64 {
    if small {
        (budget / 32).clamp(RESERVE_LEAST_SMALL, RESERVE_MOST)
    } else {
        (budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// Whether a card of `physical` bytes of dedicated memory
/// (`Host::adapter_memory`; 0: unknown) is a small one: one where the stream
/// pool is what the card runs short of. Cards come with 4, 6 or 8 GB and up,
/// reported as about that many GiB, so the line at 9 GiB has no card near
/// it. `--card-budget` does not make a card small: the class is the card's.
pub(crate) fn small_card(physical: u64) -> bool {
    physical != 0 && physical < SMALL_CARD_MEMORY
}

/// The dedicated memory under which a card is a small one ([`small_card`]).
/// Raised to 9 GiB so 8 GB cards (e.g. RX 6600) also use the 1/32 idle texture-heap
/// reserve (~180 MB) instead of 1/16 (~360 MB), freeing ~180-200 MB of VRAM.
const SMALL_CARD_MEMORY: u64 = 9 << 30;
/// The least of [`Figures::reserve`] on a small card.
const RESERVE_LEAST_SMALL: u64 = 128 << 20;

/// The least margin between the budget and the target.
const MARGIN_LEAST: u64 = 256 << 20;
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

/// Whether the host's card is a small one ([`small_card`]), asked once.
static SMALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// The card's room under the target at the last look, with the count of
/// looks it is from, in one word ([`room`]): the count in the high 32 bits,
/// the room in the low 32 in [`ROOM_UNIT`]s, [`NO_FIGURES`] where the system
/// reports none. One word, so a reader never pairs one look's count with
/// another look's room: two words, however ordered, let a reader take the
/// count of one look and the room of the next. Before a look: count 0, no
/// figures.
static ROOM_LOOK: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
/// The room's unit in [`ROOM_LOOK`]: the pager's own (it counts its use in
/// 64 KiB). A room is rounded down to it, never up past what the look gave.
const ROOM_UNIT: u64 = 64 << 10;
const NO_FIGURES: u32 = u32::MAX;

/// A look that gave `room` (`None`: no figures), published in `word` in one
/// store with the next count of looks (wrapping at 32 bits; a count is only
/// compared with another for change).
fn publish_room(word: &AtomicU64, room: Option<u64>) {
    let units = room.map_or(NO_FIGURES, |r| (r / ROOM_UNIT).min(u64::from(NO_FIGURES - 1)) as u32);
    let _ = word.fetch_update(std::sync::atomic::Ordering::Release, Relaxed, |w| {
        Some(((w >> 32).wrapping_add(1) & 0xFFFF_FFFF) << 32 | u64::from(units))
    });
}

/// The count of looks and the room (`None`: no figures) in `word`, both of
/// one look ([`publish_room`]).
fn read_room(word: &AtomicU64) -> (u64, Option<u64>) {
    let w = word.load(std::sync::atomic::Ordering::Acquire);
    let units = w as u32;
    (w >> 32, (units != NO_FIGURES).then(|| u64::from(units) * ROOM_UNIT))
}

/// The card's room under the target as of the last look ([`ROOM_LOOK`]),
/// `None` where the system reports no figures, with the count of looks it
/// is from: without a look, for a caller under a lock of the title's, which
/// a look (this module's lock, the system's figures, the heaps' count)
/// must not be taken under (`crate::pager`'s loan). The room is the card's
/// free memory under the target past everything on it now, whoever's.
pub(crate) fn room() -> (u64, Option<u64>) {
    read_room(&ROOM_LOOK)
}

/// A look at the card that gave `room` (`None`: no figures), for tests.
#[cfg(test)]
pub(crate) fn set_room(room: Option<u64>) {
    publish_room(&ROOM_LOOK, room);
}

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    // Before the look is kept: a later caller with a host gets its own.
    let Some(host) = crate::host::host_if_initialized() else {
        return (None, 0);
    };
    let frame = crate::frame::current();
    let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
        return (l.figures, l.heaps);
    }
    let asked = ASKED.load(Relaxed);
    let small = *SMALL.get_or_init(|| small_card(host.adapter_memory()));
    l.figures = host.video_memory().map(|[system, used, ..]| Figures {
        budget: if asked == 0 { system } else { system.min(asked) },
        system,
        used,
        small,
    });
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    publish_room(&ROOM_LOOK, l.figures.map(|f| f.target().saturating_sub(f.used)));
    PLACED_SINCE.store(0, Relaxed);
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if l.figures.is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    (l.figures, l.heaps)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// Whether adaptive far-band texture thinning under VRAM pressure is active
/// (`LARP_ADAPTIVE_TEX`, default on).
fn adaptive_tex_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_ADAPTIVE_TEX", "adaptive far-band texture pressure shield")
}

/// The levels below the title's choice for a texture the title put in `band`
/// (0 the coarsest/farthest, 3 the finest/nearest): combines the player's
/// texture detail setting with streaming pressure ([`Pressure`]).
pub fn band_drop(band: u32) -> u32 {
    let base = texture_drop();
    if !adaptive_tex_on() {
        return base;
    }
    let level = PRESSURE_LEVEL.load(Relaxed) as u32;
    let drop = band_drop_for(base, level, band);
    if band.saturating_sub(drop) < band.saturating_sub(base) {
        THINNED.fetch_add(1, Relaxed);
    }
    drop
}

/// Add pressure to the configured drop, keeping the nearest band at
/// the player's setting until the refusal-only emergency level.
pub(crate) fn band_drop_for(base: u32, level: u32, band: u32) -> u32 {
    base.saturating_add(adaptive_drop(level, band)).min(MOST_TEXTURE_DROP)
}

/// Actual band reductions (the caller saturates at zero), and transitions
/// since the last five-second report. Calls are not unique textures.
static THINNED: AtomicU64 = AtomicU64::new(0);
static TRANSITIONS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn pressure_counts() -> [u64; 2] {
    [TRANSITIONS.swap(0, Relaxed), THINNED.swap(0, Relaxed)]
}

/// The levels the streaming pressure `level` takes off a texture in `band`:
/// the farthest bands first, the nearest last, so what is in front of the
/// camera keeps its detail longest.
///
/// | level | bands 0-1 (far) | band 2 | band 3 (near) |
/// |-------|-----------------|--------|---------------|
/// | 0     | 0               | 0      | 0             |
/// | 1     | 1               | 0      | 0             |
/// | 2     | 1               | 1      | 0             |
/// | 3     | 2               | 2      | 0             |
/// | 4     | 2               | 2      | 2             |
pub(crate) fn adaptive_drop(level: u32, band: u32) -> u32 {
    let far = band <= 1;
    match level {
        0 => 0,
        1 => u32::from(far),
        2 => u32::from(band <= 2),
        3 => 2 * u32::from(band <= 2),
        _ => MOST_TEXTURE_DROP,
    }
}

/// Streaming pressure state machine: steps up after `RAISE_FRAMES` consecutive
/// pressured / refused frames, and smoothly restores after `LOWER_FRAMES` calm
/// frames (with bounce hysteresis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pressure {
    pub(crate) level: u32,
    hot: u32,
    calm: u32,
    bounces: u32,
    since_lower: u32,
    settle: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) refused: u64,
    pub(crate) pool_milli: u64,
    pub(crate) card_over: bool,
    hold: bool,
    urgent: bool,
    // Some only for small cards with the new policy enabled.
    base: Option<u32>,
}

const PRESSURE_GAP: u64 = 64 << 20;
const SETTLE_FRAMES: u32 = 60;

impl Sample {
    fn new(refused: u64, pool_milli: u64, figures: Option<Figures>, base: Option<u32>) -> Self {
        let base = base.filter(|_| figures.is_some_and(|f| f.small && f.budget != 0));
        let card_over = figures.is_some_and(|f| {
            let threshold = if base.is_some() { f.thin_at() } else { f.target() };
            f.used > threshold
        });
        let hold = card_over
            || (base.is_some() && figures.is_some_and(|f| f.used >= f.target().saturating_sub(PRESSURE_GAP)));
        let urgent = figures.is_some_and(|f| f.budget.saturating_sub(f.used) <= RESERVE_LEAST_SMALL);
        Self { refused, pool_milli, card_over, hold, urgent, base }
    }
}

pub(crate) const MOST_PRESSURE: u32 = 4;
/// The most the card past its target raises the pressure to (far and middle
/// bands thinned, the nearest kept crisp).
const CARD_OVER_MOST: u32 = 3;
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 450;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 3;

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    const NEW: Pressure = Pressure { level: 0, hot: 0, calm: 0, bounces: 0, since_lower: u32::MAX, settle: 0 };

    pub(crate) fn step(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        // After the title's saturating subtraction, base 1 has just two
        // non-emergency choices: levels 0/1 -> [0,0,1,2], 2/3 -> [0,0,0,2].
        // At base 2 even emergency cannot change the configured bands.
        let ceiling = match s.base {
            Some(1) => 2,
            Some(2..) => 0,
            _ => CARD_OVER_MOST,
        };
        let settling = self.settle > 0 && s.base.is_some() && !s.urgent;
        self.settle = self.settle.saturating_sub(1);
        let card_pressed = s.card_over && self.level < ceiling && !settling;
        let pressed = s.refused > 0 || card_pressed;
        if pressed {
            self.calm = 0;
            self.hot = self.hot.saturating_add(1);
            if self.hot >= RAISE_FRAMES && self.level < MOST_PRESSURE {
                self.hot = 0;
                if self.since_lower <= BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level = if s.base == Some(1) && self.level == 0 { 2 } else { self.level + 1 };
                if s.base.is_some() {
                    self.settle = SETTLE_FRAMES;
                }
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        if s.pool_milli >= 900 || (s.hold && self.level <= CARD_OVER_MOST) {
            self.calm = 0;
            return None;
        }
        self.calm = self.calm.saturating_add(1);
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level = match (s.base, self.level) {
                (Some(1), 4) => 2,
                (Some(1), 2) => 0,
                _ => self.level - 1,
            };
            self.since_lower = 0;
            if self.level == 0 {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

static PRESSURE_LEVEL: AtomicU64 = AtomicU64::new(0);
static PRESSURE_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
static PRESSURE: Mutex<(Pressure, u64)> = Mutex::new((Pressure::NEW, 0));

const SUMMARY_FRAMES: u64 = 900;

/// Steps the streaming pressure once per title frame (`crate::frame`).
pub(crate) fn pressure_tick(frame: u64) {
    let last = PRESSURE_FRAME.load(Relaxed);
    if last == frame || PRESSURE_FRAME.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let Some((refused_total, used, budget)) = crate::pager::pressure_sample() else { return };
    let Ok(mut g) = PRESSURE.try_lock() else { return };
    let (p, seen) = &mut *g;
    let refused = refused_total.saturating_sub(*seen);
    *seen = refused_total;
    let card = figures();
    let pool_milli = if budget == 0 { 0 } else { (u128::from(used) * 1000 / u128::from(budget)) as u64 };
    if frame % SUMMARY_FRAMES == 0 {
        summary(p.level, used, budget, refused);
    }
    let sample = Sample::new(refused, pool_milli, card, crate::perf_flags::opt_mip_pressure().then(texture_drop));
    let previous = p.level;
    if let Some(level) = p.step(sample) {
        PRESSURE_LEVEL.store(u64::from(level), Relaxed);
        TRANSITIONS.fetch_add(1, Relaxed);
        tracing::info!(
            level,
            previous,
            card_mb = card.map(|f| f.used >> 20),
            card_budget_mb = card.map(|f| f.budget >> 20),
            thin_at_mb = card.map(|f| (if sample.base.is_some() { f.thin_at() } else { f.target() }) >> 20),
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            card_over = sample.card_over,
            "streaming pressure: far streamed textures thinned to level {level} of {MOST_PRESSURE} (0: as configured, 4: emergency including nearest)"
        );
    }
}

fn summary(level: u32, pool: u64, pool_budget: u64, refused: u64) {
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else { return };
    let (heaps, taken) = crate::texheap::blocks()
        .zip(crate::texheap::bytes())
        .map_or((0, 0), |([_, pooled, all, _], [_, taken])| {
            (pooled, taken.saturating_sub(all.saturating_sub(pooled)))
        });
    let a = crate::hostmem::now();
    let pools = a
        .largest(crate::hostmem::Place::Card)
        .iter()
        .map(|(pool, bytes)| format!("{pool:?} {}", mb(*bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    let free = mb(a.free[crate::hostmem::Place::Card as usize]);
    let [sides, hashes] = crate::shadow::card_bytes();
    let [slab, packed, mapped, committed, pieces] = crate::hostmem::copy_backing();
    let [empty, geometry, other] = crate::heaps::card_slack();
    let [paged, refused_paging, views_waited, queue_waits] = crate::residency::async_counts();
    tracing::info!(
        copies_slab_kib = slab >> 10,
        copies_packed_kib = packed >> 10,
        copies_mapped_kib = mapped >> 10,
        copies_committed_kib = committed >> 10,
        copies_pieces_kib = pieces >> 10,
        // Logical payloads overlap physical backing and include the alias pool.
        owned_payload_kib = crate::shadow::owned_copies()[1] >> 10,
        uploaded_payload_kib = crate::shadow::uploaded_copies()[1] >> 10,
        streamed_free_kib = a.streamed_free >> 10,
        buffer_spare_kib = empty >> 10,
        geometry_free_kib = geometry >> 10,
        other_buffer_free_kib = other >> 10,
        paged, refused_paging, views_waited, queue_waits,
        "card memory backing and free space"
    );
    tracing::info!(
        pools = %pools,
        free_in_layer_heaps_mb = free,
        shadow_sides_mb = mb(sides),
        shadow_hashes_mb = mb(hashes),
        card_mb = mb(f.used),
        budget_mb = mb(f.budget),
        target_mb = mb(f.target()),
        heaps_mb = mb(heaps),
        taken_mb = mb(taken),
        kept_mb = mb(crate::mips::kept_bytes()),
        pool_mb = mb(pool),
        pool_budget_mb = mb(pool_budget),
        refused,
        level,
        "card memory summary"
    );
}

pub fn pressure_level() -> u32 {
    PRESSURE_LEVEL.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        larp_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    f.used + grown + bytes <= f.target()
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks, and
/// what one of them was allowed is taken for the next in the same
/// operation ([`reserve_placement`]), so the ceiling holds for copies made
/// at once as it does for copies made one after another.
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    reserve_placement(&PLACED_SINCE, f.used, f.budget / 10 * 8, bytes)
}

/// Remaining headroom under the 80% VRAM placement line for promoting spilled
/// read-only shadows (`placeline::mover`).
pub(crate) fn placement_room() -> u64 {
    let Some(f) = figures() else { return 0 };
    (f.budget / 10 * 8).saturating_sub(f.used.saturating_add(PLACED_SINCE.load(Relaxed)))
}

/// Whether the card's budget is under [`SHARE_UNDER`] (e.g. 8 GB GPUs).
pub(crate) fn tight_budget() -> bool {
    static TIGHT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    match TIGHT.get() {
        Some(&tight) => tight,
        None => figures().is_some_and(|f| *TIGHT.get_or_init(|| f.budget < SHARE_UNDER)),
    }
}

/// Tests `bytes` against the placement's ceiling (the limit less the use
/// `used`) and takes them in `placed` in one operation, where they fit:
/// what [`may_place`] leans on. A look and then an add is not one
/// operation: copies made at once on a load's threads each saw the same
/// count between two looks, each passed the test, and each added, so the
/// ceiling was passed by a copy's bytes for every thread in the window. The
/// sums are checked, so a ceiling under the use, or a count that would
/// wrap, refuses rather than passes.
fn reserve_placement(placed: &AtomicU64, used: u64, limit: u64, bytes: u64) -> bool {
    placed
        .fetch_update(Relaxed, Relaxed, |current| {
            let next = current.checked_add(bytes)?;
            (next <= limit.checked_sub(used)?).then_some(next)
        })
        .is_ok()
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1` or `0` says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| match std::env::var("LARP_ALIAS_SHARE").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| f.budget < SHARE_UNDER)),
    })
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]): as a Series S, with a host copy each, the layer held
/// 9.4 to 9.7 GB on the card. (The system's budget is under the card's
/// size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all, block]| {
        format!(
            "; the streamed textures' heaps: {blocks} of {} MB, {} MB in heaps of one texture",
            mb(block),
            mb(all.saturating_sub(pooled))
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn a_look_is_read_with_its_own_room() {
        let word = AtomicU64::new(NO_FIGURES as u64);
        assert_eq!(read_room(&word), (0, None));
        publish_room(&word, Some(300 << 20));
        assert_eq!(read_room(&word), (1, Some(300 << 20)));
        publish_room(&word, Some((1 << 20) + 1));
        assert_eq!(read_room(&word), (2, Some(1 << 20)));
        publish_room(&word, None);
        assert_eq!(read_room(&word), (3, None));
        publish_room(&word, Some(u64::MAX));
        assert_eq!(read_room(&word), (4, Some(u64::from(NO_FIGURES - 1) * ROOM_UNIT)));
        word.store((0xFFFF_FFFF << 32) | u64::from(NO_FIGURES), Relaxed);
        publish_room(&word, Some(ROOM_UNIT));
        assert_eq!(read_room(&word), (0, Some(ROOM_UNIT)));
    }

    fn room_of(count: u64) -> u64 {
        (count % 4093 + 1) * ROOM_UNIT
    }

    /// Eight copies made at once for the last bytes of the placement's
    /// ceiling: one is taken and its bytes counted, the seven refused with
    /// nothing counted. A look and then an add passes all eight here.
    #[test]
    fn one_copy_at_a_time_takes_the_last_bytes_of_the_placement_ceiling() {
        let placed = AtomicU64::new(0);
        let barrier = std::sync::Barrier::new(8);
        let winners: usize = std::thread::scope(|s| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        reserve_placement(&placed, 16, 24, 8)
                    })
                })
                .collect();
            workers.into_iter().map(|w| usize::from(w.join().expect("a copy's thread held"))).sum()
        });
        assert_eq!(winners, 1, "the ceiling was taken by more than one copy");
        assert_eq!(placed.load(Relaxed), 8, "a copy refused was counted anyway");
        // A use past the ceiling, and a count that would wrap, refuse.
        assert!(!reserve_placement(&placed, 25, 24, 0));
        assert!(!reserve_placement(&placed, 0, u64::MAX, u64::MAX));
        assert_eq!(placed.load(Relaxed), 8);
    }

    #[test]
    fn a_reader_never_pairs_one_looks_count_with_anothers_room() {
        static WORD: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
        static DONE: AtomicBool = AtomicBool::new(false);
        // A busy machine can complete the entire write loop before a
        // reader is scheduled. Start the race after each has sampled once.
        let ready = std::sync::Arc::new(std::sync::Barrier::new(4));
        publish_room(&WORD, Some(room_of(1)));
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let ready = ready.clone();
                std::thread::spawn(move || {
                    let (mut reads, mut last) = (0u64, 0u64);
                    while !DONE.load(Relaxed) {
                        let (count, room) = read_room(&WORD);
                        if reads == 0 {
                            ready.wait();
                        }
                        assert_eq!(room, Some(room_of(count)), "look {count} read with another look's room");
                        assert!(count >= last, "a look read before one already read");
                        last = count;
                        reads += 1;
                    }
                    reads
                })
            })
            .collect();
        ready.wait();
        for count in 2..=200_000 {
            publish_room(&WORD, Some(room_of(count)));
        }
        DONE.store(true, Relaxed);
        let reads: u64 = readers.into_iter().map(|r| r.join().expect("a reader held")).sum();
        assert!(reads > 0);
        assert_eq!(read_room(&WORD), (200_000, Some(room_of(200_000))));
    }

    #[test]
    fn adaptive_pressure_thins_far_bands_first_and_keeps_near_crisp() {
        assert_eq!((0..=3).map(|b| band_drop_for(0, 0, b)).collect::<Vec<_>>(), [0, 0, 0, 0]);
        assert_eq!((0..=3).map(|b| band_drop_for(0, 1, b)).collect::<Vec<_>>(), [1, 1, 0, 0]);
        assert_eq!((0..=3).map(|b| band_drop_for(0, 2, b)).collect::<Vec<_>>(), [1, 1, 1, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(3, b)).collect::<Vec<_>>(), [2, 2, 2, 0]);
        for base in 0..=MOST_TEXTURE_DROP {
            for level in 0..=CARD_OVER_MOST {
                assert_eq!(band_drop_for(base, level, 3), base);
            }
            assert_eq!(band_drop_for(base, MOST_PRESSURE, 3), MOST_TEXTURE_DROP);
        }
        // Series S base texture_drop=1: level 0 leaves [1,1,1,1], card_over level 1 thins ONLY far bands 0-1 to 2,
        // level 2 thins bands 0-2 to 2, and near hero band 3 ALWAYS stays crisp at 1 under card_over!
        assert_eq!((0..=3).map(|b| band_drop_for(1, 0, b)).collect::<Vec<_>>(), [1, 1, 1, 1]);
        assert_eq!((0..=3).map(|b| band_drop_for(1, 1, b)).collect::<Vec<_>>(), [2, 2, 1, 1]);
        assert_eq!((0..=3).map(|b| band_drop_for(1, 2, b)).collect::<Vec<_>>(), [2, 2, 2, 1]);
    }

    #[test]
    fn small_card_pressure_preserves_the_allocation_margin_and_ignores_target_noise() {
        let mut p = Pressure::default();
        let mut f = Figures { budget: 5616 << 20, system: 5616 << 20, used: 5207 << 20, small: true };
        assert_eq!(f.target(), 5265 << 20);
        assert_eq!(f.thin_at(), 5329 << 20);
        for used in [5207, 5266, 5276, 5329].into_iter().cycle().take(2400) {
            f.used = used << 20;
            assert_eq!(p.step(Sample::new(0, 647, Some(f), Some(1))), None);
        }
        assert_eq!(p.level, 0);
        assert!(Sample::new(0, 647, Some(f), None).card_over);
        assert!(Sample::new(0, 647, Some(Figures { small: false, ..f }), Some(1)).card_over);
        for budget in [0, 64, 256, 3072, 4096, 5068, 5616, 8192] {
            f.budget = budget << 20;
            assert!(f.thin_at() >= f.target());
            assert!(f.thin_at() <= f.budget.saturating_sub(MARGIN_LEAST));
            assert!(f.thin_at() - f.target() <= PRESSURE_GAP);
        }
    }

    #[test]
    fn series_s_pressure_changes_the_effective_bands_once_then_waits_for_real_room() {
        let sample = |used: u64| {
            let f = Figures { budget: 5616 << 20, system: 5616 << 20, used: used << 20, small: true };
            Sample::new(0, 647, Some(f), Some(1))
        };
        let bands = |level| [0u32, 1, 2, 3].map(|b| b.saturating_sub(band_drop_for(1, level, b)));
        assert_eq!(bands(0), bands(1));
        assert_eq!(bands(2), bands(3));
        let mut p = Pressure::default();
        for _ in 1..RAISE_FRAMES {
            assert_eq!(p.step(sample(5330)), None);
        }
        assert_eq!(p.step(sample(5330)), Some(2));
        assert_eq!(bands(p.level), [0, 0, 0, 2]);
        for used in [5201, 5265, 5330, 5616].into_iter().cycle().take(3000) {
            assert_eq!(p.step(sample(used)), None);
        }
        for _ in 1..LOWER_FRAMES {
            assert_eq!(p.step(sample(5200)), None);
        }
        assert_eq!(p.step(sample(5200)), Some(0));
        assert_eq!(bands(p.level), [0, 0, 1, 2]);
    }

    #[test]
    fn brief_pressure_cannot_accumulate_across_safe_samples() {
        let f = Figures { budget: 5616 << 20, system: 5616 << 20, used: 5330 << 20, small: true };
        let hot = Sample::new(0, 647, Some(f), Some(1));
        let safe = Sample::new(0, 647, Some(Figures { used: 5329 << 20, ..f }), Some(1));
        let mut p = Pressure::default();
        for _ in 0..100 {
            for _ in 1..RAISE_FRAMES {
                assert_eq!(p.step(hot), None);
            }
            assert_eq!(p.step(safe), None);
        }
        let mut legacy = Pressure::default();
        for _ in 0..3 * RAISE_FRAMES {
            legacy.step(Sample::new(0, 647, Some(f), None));
        }
        assert_eq!(legacy.level, CARD_OVER_MOST);
        assert_eq!(p.level, 0);
    }

    #[test]
    fn soft_pressure_settles_without_delaying_critical_pressure_or_refusals() {
        let f = Figures { budget: 5068 << 20, system: 5068 << 20, used: 4830 << 20, small: true };
        let soft = Sample::new(0, 500, Some(f), Some(0));
        let critical = Sample::new(0, 500, Some(Figures { used: 4942 << 20, ..f }), Some(0));
        let mut p = Pressure::default();
        for _ in 0..RAISE_FRAMES {
            p.step(soft);
        }
        assert_eq!(p.level, 1);
        let mut urgent = p;
        let mut refused = p;
        for _ in 0..SETTLE_FRAMES {
            assert_eq!(p.step(soft), None);
        }
        for _ in 0..RAISE_FRAMES {
            p.step(soft);
        }
        assert_eq!(p.level, 2);
        for _ in 0..3 * RAISE_FRAMES {
            urgent.step(critical);
            refused.step(Sample { refused: 1, ..soft });
        }
        assert_eq!(urgent.level, CARD_OVER_MOST);
        assert_eq!(refused.level, MOST_PRESSURE);
    }

    #[test]
    fn pressure_raises_on_card_over_and_recovers_after_calm() {
        const CALM: Sample = Sample { refused: 0, pool_milli: 500, card_over: false, hold: false, urgent: false, base: None };
        const OVER: Sample = Sample { card_over: true, hold: true, ..CALM };
        let mut p = Pressure::default();
        for _ in 0..(RAISE_FRAMES - 1) {
            assert_eq!(p.step(OVER), None);
        }
        assert_eq!(p.step(OVER), Some(1));
        for _ in 0..(RAISE_FRAMES - 1) {
            assert_eq!(p.step(OVER), None);
        }
        assert_eq!(p.step(OVER), Some(2));
        for _ in 0..(RAISE_FRAMES - 1) {
            assert_eq!(p.step(OVER), None);
        }
        assert_eq!(p.step(OVER), Some(3));
        // Even sustained card pressure cannot enter the emergency band.
        for _ in 0..100 {
            assert_eq!(p.step(OVER), None);
        }
        assert_eq!(p.level, CARD_OVER_MOST);
        let mut emergency = p;
        for _ in 0..RAISE_FRAMES {
            emergency.step(Sample { refused: 1, ..OVER });
        }
        assert_eq!(emergency.level, 4);
        // Calm restores one level at a time.
        for _ in 0..(LOWER_FRAMES - 1) {
            assert_eq!(p.step(CALM), None);
        }
        assert_eq!(p.step(CALM), Some(2));
    }
}
