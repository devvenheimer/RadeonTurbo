use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use super::*;

pub(crate) struct QueueGate(ID3D12Fence, Sender<()>);

impl QueueGate {
    pub(crate) fn new(host: &Host, queue: usize, timeout: Duration) -> Self {
        Self::on_queue(host, &host.queues[queue], timeout)
    }

    fn on_queue(host: &Host, queue: &ID3D12CommandQueue, timeout: Duration) -> Self {
        let fence: ID3D12Fence =
            unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        unsafe { queue.Wait(&fence, 1) }.unwrap();
        let (cancel, stopped) = channel();
        let watchdog_fence = fence.clone();
        // Keep a synchronous submission from hanging the suite if it
        // incorrectly waits for this queue before the test can resume it.
        std::thread::spawn(move || {
            if stopped.recv_timeout(timeout).is_err() {
                let _ = unsafe { watchdog_fence.Signal(1) };
            }
        });
        Self(fence, cancel)
    }

    pub(crate) fn is_closed(&self) -> bool {
        unsafe { self.0.GetCompletedValue() == 0 }
    }
}

impl Drop for QueueGate {
    fn drop(&mut self) {
        let result = unsafe { self.0.Signal(1) };
        let _ = self.1.send(());
        if !std::thread::panicking() {
            result.expect("release the host queue gate");
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueueState {
    pub signalled: u64,
    pub completed: u64,
    pub waited_for_other: u64,
}

pub(crate) fn queue_state(host: &Host, queue: usize) -> QueueState {
    QueueState {
        signalled: host.signalled[queue].load(Ordering::Acquire),
        completed: unsafe { host.fences[queue].GetCompletedValue() },
        waited_for_other: host.waited.lock().unwrap_or_else(|e| e.into_inner())[queue],
    }
}

pub(crate) fn adapter_name(host: &Host) -> String {
    let adapter = host
        .adapter
        .as_ref()
        .expect("identify the test's D3D12 adapter");
    let description = unsafe { adapter.GetDesc1() }.expect("describe the test's D3D12 adapter");
    String::from_utf16_lossy(&description.Description)
        .trim_end_matches('\0')
        .to_owned()
}

#[test]
#[ignore = "requires a small native Radeon with D3D12"]
fn overlapping_uploads_preserve_latest_bytes_on_the_copy_queue() {
    let host = host().unwrap();
    assert!(compact_scratch(host));
    let (src, mapped) = host.upload_buffer(Pool::Bind, 8192).unwrap();
    let dst = host.uav_buffer(Pool::Bind, 4096).unwrap();
    let result = host.read_back_buffer(Pool::ReadBack, 4096).unwrap();
    let data: Vec<u8> = (0..8192).map(|i| (i * 13 + i / 37) as u8).collect();
    // SAFETY: mapped for the entire upload, kept alive through the marker.
    unsafe { mapped.copy_from_nonoverlapping(data.as_ptr(), data.len()) };
    let mut expected = data[..4096].to_vec();
    let mut batch = Vec::new();
    for i in 0..64usize {
        let (at, offset, len) = if i == 0 { (0, 0, 4096) } else { (i * 40, 4096 + i * 48, 96) };
        expected[at..at + len].copy_from_slice(&data[offset..offset + len]);
        batch.push(CopyRef {
            class: CopyClass::Heap, to: &dst, from: &src,
            offset: offset as u64, at: at as u64, len: len as u64,
        });
    }
    let before = COMPACT_BATCHES.load(Ordering::Relaxed);
    host.copy_send_refs(1, &batch);
    assert!(COMPACT_BATCHES.load(Ordering::Relaxed) > before);
    let (_lease, list) = host.copy_list().unwrap();
    // SAFETY: the previous ExecuteCommandLists completes on the same queue
    // before readback. The CPU waits for both executions before mapping.
    unsafe {
        list.CopyBufferRegion(&result, 0, &dst, 0, 4096);
        list.Close().unwrap();
        host.copy_queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        host.copy_queue.Signal(&fence, 1).unwrap();
        wait_for_marker(&fence, 1);
        let mut ptr = std::ptr::null_mut();
        result.Map(0, None, Some(&mut ptr)).unwrap();
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), expected.len());
        assert_eq!(bytes.iter().zip(&expected).position(|(a, b)| a != b), None);
        result.Unmap(0, None);
    }
}

#[test]
#[ignore = "requires a D3D12 adapter with graphics and copy queues"]
fn sparse_unmap_waits_for_pending_copies() {
    let host = host().expect("a D3D12 device with enhanced barriers");
    println!("D3D12 adapter: {}", adapter_name(host));
    let _submission = host.submitted.lock().unwrap();
    let gate = QueueGate::on_queue(host, &host.copy_queue, Duration::from_secs(5));
    let progress: ID3D12Fence =
        unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();

    // Publish the queued gate through the same fence as an outstanding upload.
    COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
    host.signal_copies();
    let pending = host.copy_sent.load(Ordering::Acquire);

    host.tiles_send(false, |graphics| {
        unsafe { graphics.Signal(&progress, 1) }.unwrap()
    });
    wait_for_marker(&progress, 1);
    assert!(gate.is_closed(), "a new mapping waited for the copy queue");

    host.tiles_send(true, |graphics| {
        assert_eq!(
            host.copy_waited.lock().unwrap()[crate::queues::GRAPHICS],
            pending,
            "the unmap reached the graphics queue before the copy wait"
        );
        unsafe { graphics.Signal(&progress, 2) }.unwrap();
    });
    assert!(unsafe { host.copy_fence.GetCompletedValue() } < pending);
    assert_eq!(unsafe { progress.GetCompletedValue() }, 1);

    drop(gate);
    wait_for_marker(&progress, 2);
    assert!(unsafe { host.copy_fence.GetCompletedValue() } >= pending);
}

#[test]
#[ignore = "requires a D3D12 adapter with graphics and copy queues"]
fn a_geometry_map_goes_behind_the_pending_copies() {
    let host = host().expect("a D3D12 device with enhanced barriers");
    println!("D3D12 adapter: {}", adapter_name(host));
    let _submission = host.submitted.lock().unwrap();
    let gate = QueueGate::on_queue(host, &host.copy_queue, Duration::from_secs(5));
    let progress: ID3D12Fence =
        unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();

    // An upload the copy queue has not run: the place `crate::sparse::send`
    // puts a map of the pieces' buffers behind.
    COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
    host.signal_copies();
    let pending = host.copy_sent.load(Ordering::Acquire);
    assert!(pending > 0, "the test's upload was not signalled");

    host.tiles_behind_copies();
    host.tiles_send(false, |graphics| {
        assert_eq!(
            host.copy_waited.lock().unwrap()[crate::queues::GRAPHICS],
            pending,
            "the map reached the graphics queue before the copy wait"
        );
        unsafe { graphics.Signal(&progress, 1) }.unwrap()
    });
    assert!(unsafe { host.copy_fence.GetCompletedValue() } < pending);
    assert!(gate.is_closed(), "the copy queue was let past its gate");
    // The map's signal is behind the copy wait: it cannot complete while the
    // copy queue is held.
    assert_eq!(unsafe { progress.GetCompletedValue() }, 0, "the map ran before the copies it is behind");

    drop(gate);
    wait_for_marker(&progress, 1);
    assert!(unsafe { host.copy_fence.GetCompletedValue() } >= pending);
}

#[test]
#[ignore = "requires a D3D12 adapter with a graphics queue"]
fn graphics_prelude_upload_is_visible_to_its_consumer() {
    let host = host().unwrap();
    let mut submitted = host.submitted.lock().unwrap();
    let queue = crate::queues::GRAPHICS;
    // Cover a merged batch, an early flush before standalone card work,
    // and the unbatched opt-out. All must expose the same bytes.
    for (coalesce, flush) in [(true, false), (true, true), (false, false)] {
        let (upload, mapped) = host.upload_buffer(Pool::Bind, 256).unwrap();
        let data = host.uav_buffer(Pool::Bind, 256).unwrap();
        let readback = host.read_back_buffer(Pool::ReadBack, 256).unwrap();
        let (_up, helper) = host.small_list().unwrap();
        let (_down, consumer) = host.small_list().unwrap();
        let expected = 0x7a35_29b1u32;
        // SAFETY: mapped upload and open direct lists, in-bounds copies.
        // Both leases and all resources live through the completion fence.
        unsafe {
            mapped.cast::<u32>().write_unaligned(expected);
            helper.ResourceBarrier(&[transition(&data, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
            helper.CopyBufferRegion(&data, 0, &upload, 0, 4);
            helper.ResourceBarrier(&[transition(&data, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            helper.Close().unwrap();
            consumer.CopyBufferRegion(&readback, 0, &data, 0, 4);
            consumer.Close().unwrap();
        }
        let mut batch = PreludeSends { coalesce, ..Default::default() };
        batch.send(host, &helper);
        if flush {
            batch.flush(host);
        }
        let mut lists = vec![Some(consumer.cast().unwrap())];
        batch.prepend_into(&mut lists, &mut []);
        assert_eq!(lists.len(), if coalesce && !flush { 2 } else { 1 });
        let fence = host.send_lists(&mut submitted, queue, &lists).unwrap();
        batch.finish();
        wait_for_marker(&host.fences[queue], fence);
        // SAFETY: the GPU has finished the readback and the bytes are mapped.
        let actual = unsafe {
            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let value = ptr.cast::<u32>().read_unaligned();
            readback.Unmap(0, None);
            value
        };
        assert_eq!(actual, expected, "coalesce={coalesce} flush={flush}");
    }
}

fn wait_for_marker(fence: &ID3D12Fence, value: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let completed = unsafe { fence.GetCompletedValue() };
        assert_ne!(
            completed,
            u64::MAX,
            "device removed waiting for marker {value}"
        );
        if completed >= value {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for marker {value}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
