//! A timeout is a chance to check removal, never proof of completion.
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::WaitForSingleObject;

fn check(result: WAIT_EVENT, removed: impl FnOnce() -> bool) -> Result<bool, &'static str> {
    match result {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT if removed() => Err("device removed"),
        WAIT_TIMEOUT => Ok(false),
        _ => Err("event wait failed"),
    }
}

/// Keep the ordinary path to one kernel wait. Check for removal every
/// second on stuck fences, including in builds without diagnostics.
/// A healthy device may take arbitrarily long to finish a submission.
pub(super) fn wait(event: HANDLE, what: &str, on_slow: impl FnOnce()) {
    let mut report = Some(on_slow);
    let mut slow = None;
    loop {
        // SAFETY: the caller keeps its event live for this wait.
        let result = unsafe { WaitForSingleObject(event, 1000) };
        let done = check(result, || {
            // SAFETY: plain query on the live device, only on timeout.
            super::host()
                .is_some_and(|host| unsafe { host.device.GetDeviceRemovedReason() }.is_err())
        });
        match done {
            Ok(true) => {
                if let Some(start) = slow {
                    tracing::warn!(
                        what,
                        ms = Instant::now().duration_since(start).as_millis() + 1000,
                        "card wait ended"
                    );
                }
                return;
            }
            Err(reason) => super::fail(format_args!(
                "card wait for {what}: {reason} ({:#x})",
                result.0
            )),
            Ok(false) => {
                let start = slow.get_or_insert_with(Instant::now);
                if start.elapsed() >= Duration::from_secs(4)
                    && let Some(report) = report.take()
                {
                    tracing::warn!(
                        what,
                        started = super::started(),
                        finished = super::finished(),
                        "card wait exceeded 5 s"
                    );
                    report();
                }
            }
        }
    }
}

#[test]
fn only_a_signalled_event_completes_the_wait() {
    use windows::Win32::Foundation::WAIT_FAILED;
    assert_eq!(
        check(WAIT_OBJECT_0, || panic!("fast path queried device")),
        Ok(true)
    );
    assert_eq!(check(WAIT_TIMEOUT, || false), Ok(false));
    assert!(check(WAIT_TIMEOUT, || true).is_err());
    assert!(check(WAIT_FAILED, || panic!("unexpected query")).is_err());
}
