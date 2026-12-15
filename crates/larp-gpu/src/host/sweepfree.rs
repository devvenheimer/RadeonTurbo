//! Capture release-only sweep objects together. The sweep here runs outside
//! the submission lock, so stamp the whole batch *after* unlinking it.
//! Keep completion actions on the ordinary synchronous retirement path.
use super::ReleaseEntry;
use std::cell::RefCell;

thread_local! {
    static BATCH: RefCell<Option<Vec<ReleaseEntry>>> = const { RefCell::new(None) };
}

pub(super) fn capture<T: Send + 'static>(bytes: usize, object: T) -> Option<T> {
    let mut object = Some(object);
    let _ = BATCH.try_with(|batch| {
        if let Some(entries) = batch.borrow_mut().as_mut() {
            entries.push((0, bytes, Box::new(object.take().unwrap())));
        }
    });
    object
}

struct Sweep;

impl Drop for Sweep {
    fn drop(&mut self) {
        let mut batch = BATCH.with_borrow_mut(Option::take).unwrap_or_default();
        if batch.is_empty() {
            return;
        }
        let tag = super::started();
        let count = batch.len() as u64;
        if tag <= super::finished() {
            super::RETIREMENTS[0].fetch_add(count, std::sync::atomic::Ordering::Relaxed);
            super::release_batch(batch);
        } else {
            super::RETIREMENTS[1].fetch_add(count, std::sync::atomic::Ordering::Relaxed);
            for entry in &mut batch {
                entry.0 = tag;
            }
            super::RETIRED_RELEASE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(batch);
        }
    }
}

/// Called under the single-sweeper guard. Under memory pressure keep
/// immediate reclamation, including the idle case.
pub(super) fn sweep(pressure: bool) {
    let _scope = (!pressure && crate::perf_flags::opt_release_held()).then(|| {
        BATCH.with_borrow_mut(|b| *b = Some(Vec::new()));
        Sweep
    });
    super::sweep(pressure);
}

#[test]
fn capture_is_scoped_to_the_sweeping_thread_and_keeps_byte_costs() {
    assert_eq!(capture(2, 1u32), Some(1));
    BATCH.with_borrow_mut(|b| *b = Some(Vec::new()));
    assert_eq!(capture(12, 3u32), None);
    assert_eq!(
        std::thread::spawn(|| capture(4, 5u32)).join().unwrap(),
        Some(5)
    );
    let batch = BATCH.with_borrow_mut(Option::take).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].1, 12);
    assert_eq!(batch[0].2.downcast_ref::<u32>(), Some(&3));
    assert_eq!(capture(6, 7u32), Some(7));
}
