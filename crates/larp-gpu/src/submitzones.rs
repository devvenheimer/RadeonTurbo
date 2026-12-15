//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".

use std::cell::RefCell;
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
    /// The stage this thread is in and when it began, for [`line`] (with no
    /// profiler connected, where [`STAGE`] holds nothing).
    static TIMED: std::cell::Cell<Option<(Place, std::time::Instant)>> = const { std::cell::Cell::new(None) };
}

/// The places [`line`] counts, in the order of the enum: the stage this thread
/// is in ([`to`]), and the place it entered inside it ([`enter`], whose guard
/// resumes it).
const PLACES: usize = 26;
const _: () = assert!(Place::FrameWait as usize == PLACES - 1);

/// Microseconds in each [`Place`] since the last line: what the frame line's
/// "preparing" is spent in, without a profiler connected.
static MICROS: [std::sync::atomic::AtomicU64; PLACES] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PLACES];

/// [`PLACES`]' place `i`.
fn place_of(i: usize) -> Place {
    const ALL: [Place; PLACES] = [
        Place::Lock,
        Place::Plan,
        Place::Blocked,
        Place::Sweep,
        Place::Begin,
        Place::AskOnce,
        Place::Steps,
        Place::Preludes,
        Place::Flush,
        Place::Snapshots,
        Place::PiecesSend,
        Place::TextureSend,
        Place::SmallSend,
        Place::CardBefore,
        Place::Execute,
        Place::After,
        Place::Sync,
        Place::Queue,
        Place::Join,
        Place::Most,
        Place::Land,
        Place::Release,
        Place::Present,
        Place::Signal,
        Place::Wait,
        Place::FrameWait,
    ];
    ALL[i]
}

/// The name a place has in [`line`].
fn name(place: Place) -> &'static str {
    match place {
        Place::Lock => "the submission lock",
        Place::Plan => "plan_card_order",
        Place::Blocked => "late_blocked",
        Place::Sweep => "the sweep",
        Place::Begin => "make_waiting",
        Place::AskOnce => "the write-watch asking",
        Place::Steps => "steps (copies, refreshes, fills)",
        Place::Preludes => "preludes",
        Place::Flush => "flushes",
        Place::Snapshots => "snapshots",
        Place::PiecesSend => "pieces_send",
        Place::TextureSend => "texture_send",
        Place::SmallSend => "small_and_heap_send",
        Place::CardBefore => "card_before",
        Place::Execute => "execute and signal",
        Place::After => "after the send",
        Place::Sync => "the waited-for submission",
        Place::Queue => "the title's ExecuteCommandLists",
        Place::Join => "execute_late: joining",
        Place::Most => "execute_late: the wait",
        Place::Land => "land",
        Place::Release => "release_held",
        Place::Present => "the title's present",
        Place::Signal => "the title's Signal",
        Place::Wait => "the title's Wait",
        Place::FrameWait => "the frame event wait",
    }
}

/// Counts the time this thread has stood in its stage, which ends now.
fn tick() {
    if let Some((place, at)) = TIMED.get() {
        MICROS[place as usize].fetch_add(
            at.elapsed().as_micros() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// The places' microseconds a frame since the last line, the heaviest first:
/// what a submission's preparing is spent in (`crate::host`'s meter).
pub(crate) fn line(frames: f64) {
    let frames = frames.max(1.0);
    let mut all: Vec<(u64, &'static str)> = (0..PLACES)
        .map(|i| {
            let us = MICROS[i].swap(0, std::sync::atomic::Ordering::Relaxed);
            ((us as f64 / frames) as u64, name(place_of(i)))
        })
        .filter(|(us, _)| *us > 0)
        .collect();
    if all.is_empty() {
        return;
    }
    all.sort_unstable_by_key(|(us, _)| std::cmp::Reverse(*us));
    let text: Vec<String> = all.iter().map(|(us, name)| format!("{name} {us}")).collect();
    tracing::info!(
        "the submit path's places (LARP_CARD_TIMES), microseconds a frame, the heaviest first: {}",
        text.join("; ")
    );
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    /// The stage this place interrupted, whose time goes on as the guard goes.
    stage: Option<Place>,
}

/// Whether the places are timed at all: tracy's zones, or the card's times
/// (`LARP_CARD_TIMES`), whose line this feeds ([`line`]). Off, no place takes
/// an `Instant`, which is the whole cost of the instrument.
#[inline(always)]
fn timed() -> bool {
    larp_tracy::ON || crate::cardzones::times()
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    if !timed() {
        return Opened { zone: None, outer: None, stage: None };
    }
    let stage = TIMED.get().map(|(stage, _)| stage);
    tick();
    TIMED.set(None);
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, stage };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer, stage }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    if !timed() {
        return Opened { zone: None, outer: None, stage: None };
    }
    let stage = TIMED.get().map(|(stage, _)| stage);
    tick();
    TIMED.set(Some((Place::Lock, std::time::Instant::now())));
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, stage };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer, stage }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(stage) = self.stage.take() {
            TIMED.set(Some((stage, std::time::Instant::now())));
        }
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    if !timed() {
        return;
    }
    tick();
    TIMED.set(Some((place, std::time::Instant::now())));
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
