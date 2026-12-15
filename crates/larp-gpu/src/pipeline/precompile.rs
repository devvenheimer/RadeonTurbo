//! Headless two-phase pipeline precompiler (`larp precompile`).
//!
//! Reads the catalog of pipelines recorded by previous runs
//! (`created-pipelines.bin`, `created-shaders.bin`, `quad-pipelines.txt`,
//! `drawn-pipelines.txt`) without loading the title executable, translates all
//! unique shaders in parallel across all CPU threads (zero `OnceLock`
//! contention), then compiles only missing D3D12 PSO blobs while capping
//! concurrent heavy compute compiles to keep private memory bounded and all
//! CPU threads saturated. Writes blobs via the parallel writer pool and emits
//! an exact-identity `warm-manifest-v1.bin` so the next game launch skips
//! warm-up in seconds.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::HostPipeline;
use super::make::Pending;

/// Summary returned by [`precompile`].
#[derive(Debug, Clone, Copy, Default)]
pub struct PrecompileStats {
    pub total_pipelines: u64,
    pub unique_shaders: u64,
    pub manifest_skipped: u64,
    pub reused_blobs: u64,
    pub compiled_new: u64,
    pub skipped_bad: u64,
    pub failed: u64,
    pub translate_ms: u64,
    pub compile_ms: u64,
    pub total_ms: u64,
}

struct CompileWork {
    compute: Vec<Arc<Pending>>,
    graphics: Vec<Arc<Pending>>,
    compute_next: AtomicUsize,
    graphics_next: AtomicUsize,
    active_compute: AtomicUsize,
    max_compute: usize,
    amd_drawn_roots: bool,
    drawn: HashSet<String>,
    done: AtomicU64,
    reused_blobs: AtomicU64,
    compiled_new: AtomicU64,
    skipped_bad: AtomicU64,
    failed: AtomicU64,
    total_to_process: u64,
    finished_lock: Mutex<bool>,
    finished_cv: Condvar,
}

impl CompileWork {
    /// Pops the next pipeline, keeping at most `max_compute` heavy compute
    /// compilations active simultaneously while filling remaining workers with
    /// graphics pipelines.
    fn pop(&self) -> Option<(Arc<Pending>, bool)> {
        // Prefer compute when under the compute concurrency cap so heavy
        // compute shaders finish alongside graphics instead of trailing at the
        // end.
        loop {
            let cur = self.active_compute.load(Ordering::Acquire);
            if cur >= self.max_compute {
                break;
            }
            let idx = self.compute_next.load(Ordering::Relaxed);
            if idx >= self.compute.len() {
                break;
            }
            if self
                .active_compute
                .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let taken = self.compute_next.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = self.compute.get(taken) {
                    return Some((p.clone(), true));
                }
                self.active_compute.fetch_sub(1, Ordering::Release);
                break;
            }
        }

        let g_idx = self.graphics_next.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = self.graphics.get(g_idx) {
            return Some((p.clone(), false));
        }

        // Graphics queue exhausted: wait briefly or take remaining compute work
        // while still respecting `max_compute` so `amdxc64` does not spike RAM.
        loop {
            if self.compute_next.load(Ordering::Relaxed) >= self.compute.len() {
                return None;
            }
            let cur = self.active_compute.load(Ordering::Acquire);
            if cur < self.max_compute
                && self
                    .active_compute
                    .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let taken = self.compute_next.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = self.compute.get(taken) {
                    return Some((p.clone(), true));
                }
                self.active_compute.fetch_sub(1, Ordering::Release);
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn mark_done(&self) {
        let now = self.done.fetch_add(1, Ordering::AcqRel) + 1;
        if now >= self.total_to_process {
            let mut finished = self.finished_lock.lock().unwrap_or_else(|e| e.into_inner());
            *finished = true;
            self.finished_cv.notify_all();
        }
    }
}

fn run_compile_worker(work: Arc<CompileWork>) {
    let slot = super::make::precompile_claim_slot();
    while let Some((p, is_compute)) = work.pop() {
        let mut released_compute = false;
        let release_compute = |flag: &mut bool| {
            if is_compute && !*flag {
                *flag = true;
                work.active_compute.fetch_sub(1, Ordering::Release);
            }
        };

        if p.should_skip_precompile() {
            work.skipped_bad.fetch_add(1, Ordering::Relaxed);
            release_compute(&mut released_compute);
            work.mark_done();
            continue;
        }

        let fast_roots = !is_compute && work.amd_drawn_roots && work.drawn.contains(p.base_key());
        let _guard = super::make::PrecompileCompile::begin(slot, &p);
        let (made, passed) = super::blobs::unless_on_disk(true, || {
            HostPipeline::new(p.shaders(), p.graphics_state(), p.is_quad(), fast_roots)
        });
        let name = super::blobs::take_last_name();
        let own_samplers = super::samplers::take_run_own();
        drop(_guard);

        if passed {
            work.reused_blobs.fetch_add(1, Ordering::Relaxed);
            super::manifest::note(p.key(), name, own_samplers);
        } else if let Some(pso) = made {
            work.compiled_new.fetch_add(1, Ordering::Relaxed);
            super::manifest::note(p.key(), name, own_samplers);
            drop(pso);
        } else {
            work.failed.fetch_add(1, Ordering::Relaxed);
        }

        release_compute(&mut released_compute);
        work.mark_done();
    }
}

fn format_eta(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0s".to_owned();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Compiles all cached catalog pipelines headlessly into the shared shader
/// cache, PSO blob cache, and `warm-manifest-v1.bin`.
pub fn precompile(jobs: Option<usize>, max_compute_override: Option<usize>) -> Result<PrecompileStats, String> {
    let total_start = Instant::now();
    let dir = super::blobs::dir()
        .ok_or_else(|| "pipeline cache directory is not configured (use_pipeline_cache)".to_owned())?
        .clone();

    // Initialize the exact same D3D12 device, adapter identity, static samplers,
    // wave-size / AMD workaround state, and RT tier as `larp run`.
    if crate::host::host().is_none() {
        return Err("failed to initialize host D3D12 device".to_owned());
    }
    crate::descriptor::host::probe_view_limit();

    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = jobs.unwrap_or(logical).clamp(1, 32);
    let max_compute = max_compute_override
        .unwrap_or_else(|| (workers / 2).clamp(2, 6))
        .clamp(1, workers);

    super::manifest::load();
    let with_quad = super::created::quads();
    let drawn = super::created::drawn();
    let amd_drawn_roots = super::make::amd_drawn_roots_enabled();
    let quad_all = super::make::quad_prewarm_enabled();

    println!(
        "precompile     dir={} workers={} max_compute={} amd_drawn_roots={}",
        dir.display(),
        workers,
        max_compute,
        amd_drawn_roots
    );

    let read_start = Instant::now();
    let mut all: Vec<Arc<Pending>> = Vec::new();
    let read = super::created::read_listed(&dir, |pending| {
        let p = Arc::new(pending);
        all.push(p.clone());
        if let Some(g) = p.graphics_state()
            && (with_quad.contains(p.key()) || (quad_all && g.takes_quad_mask()))
        {
            all.push(Arc::new(Pending::quad_of(&p)));
        }
        p
    })
    .map_err(|e| format!("failed to read created pipeline catalog in {}: {e}", dir.display()))?;

    let total_pipelines = all.len() as u64;
    println!(
        "catalog        {} pipelines ({} missing shaders) loaded in {:.2}s",
        total_pipelines,
        read.without_shader,
        read_start.elapsed().as_secs_f64()
    );
    if total_pipelines == 0 {
        return Ok(PrecompileStats {
            total_ms: total_start.elapsed().as_millis() as u64,
            ..PrecompileStats::default()
        });
    }

    // Fast-path filter: anything already covered by warm-manifest-v1.bin with
    // a present blob on disk (and not subject to fast_roots recomputation)
    // needs neither shader translation nor D3D12 pipeline creation.
    let mut manifest_skipped = 0u64;
    let mut compute_work: Vec<Arc<Pending>> = Vec::new();
    let mut graphics_work: Vec<Arc<Pending>> = Vec::new();
    for p in all {
        let is_compute = p.is_compute();
        let fast_roots = !is_compute && amd_drawn_roots && drawn.contains(p.base_key());
        if !fast_roots
            && let Some(expected) = super::manifest::expected(p.key())
            && super::blobs::on_disk(&expected)
        {
            manifest_skipped += 1;
            continue;
        }
        if is_compute {
            compute_work.push(p);
        } else {
            graphics_work.push(p);
        }
    }

    // Put previously drawn pipelines first in each queue so gameplay-critical
    // entries are always compiled and saved first.
    compute_work.sort_by_key(|p| !drawn.contains(p.base_key()));
    graphics_work.sort_by_key(|p| !drawn.contains(p.base_key()));

    let remaining = (compute_work.len() + graphics_work.len()) as u64;
    println!(
        "prefilter      {} manifest-skipped, {} to process ({} compute, {} graphics)",
        manifest_skipped,
        remaining,
        compute_work.len(),
        graphics_work.len()
    );

    if remaining == 0 {
        return Ok(PrecompileStats {
            total_pipelines,
            manifest_skipped,
            total_ms: total_start.elapsed().as_millis() as u64,
            ..PrecompileStats::default()
        });
    }

    // Phase 1: Deduplicate and pre-translate every unique shader across all
    // worker threads before any D3D12 driver calls (eliminates OnceLock stalls
    // and keeps memory low during translation).
    let mut seen_shaders: HashSet<(usize, bool)> = HashSet::new();
    let mut unique_shaders: Vec<(Arc<Shader>, bool)> = Vec::new();
    for p in compute_work.iter().chain(graphics_work.iter()) {
        let quad = p.is_quad();
        for s in p.shaders() {
            let ptr = Arc::as_ptr(s) as usize;
            if seen_shaders.insert((ptr, false)) {
                unique_shaders.push((s.clone(), false));
            }
            if quad && s.stage == "pixel" && seen_shaders.insert((ptr, true)) {
                unique_shaders.push((s.clone(), true));
            }
        }
    }
    let unique_count = unique_shaders.len() as u64;
    let translate_start = Instant::now();
    let shader_cursor = Arc::new(AtomicUsize::new(0));
    let shader_done = Arc::new(AtomicU64::new(0));
    let shaders_arc = Arc::new(unique_shaders);
    let translate_stop = Arc::new(AtomicBool::new(false));

    let reporter_done = shader_done.clone();
    let reporter_stop = translate_stop.clone();
    let translate_reporter = std::thread::Builder::new()
        .name("larp-precompile-tlog".into())
        .spawn(move || {
            while !reporter_stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                if reporter_stop.load(Ordering::Relaxed) {
                    break;
                }
                let done = reporter_done.load(Ordering::Relaxed);
                let elapsed = translate_start.elapsed().as_secs_f64().max(0.001);
                let rate = done as f64 / elapsed;
                let eta = if rate > 0.0 { (unique_count.saturating_sub(done)) as f64 / rate } else { 0.0 };
                let (hits, misses) = crate::shader_cache::counts();
                println!(
                    "[1/2 shaders]  {done:>6} / {unique_count:<6} | {rate:6.1}/s | cache {hits} hits, {misses} misses | ETA {}",
                    format_eta(eta)
                );
            }
        })
        .ok();

    let mut t_handles = Vec::with_capacity(workers);
    for w in 0..workers {
        let cursor = shader_cursor.clone();
        let done = shader_done.clone();
        let list = shaders_arc.clone();
        if let Ok(h) = std::thread::Builder::new()
            .name(format!("larp-precompile-t{w}"))
            .spawn(move || {
                loop {
                    let i = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some((shader, quad)) = list.get(i) else {
                        break;
                    };
                    if *quad {
                        let _ = shader.quad_translated();
                    } else {
                        let _ = shader.translated();
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            })
        {
            t_handles.push(h);
        }
    }
    for h in t_handles {
        let _ = h.join();
    }
    translate_stop.store(true, Ordering::Relaxed);
    if let Some(r) = translate_reporter {
        let _ = r.join();
    }
    let translate_ms = translate_start.elapsed().as_millis() as u64;
    let (hits, misses) = crate::shader_cache::counts();
    println!(
        "[1/2 shaders]  done: {unique_count} unique shaders in {:.2}s ({hits} cache hits, {misses} translated)",
        translate_ms as f64 / 1000.0
    );

    // Phase 2: Compile missing PSO blobs (and hash/register existing ones into
    // warm-manifest-v1.bin) with AMD compiler crash recovery enabled.
    let compile_start = Instant::now();
    let work = Arc::new(CompileWork {
        compute: compute_work,
        graphics: graphics_work,
        compute_next: AtomicUsize::new(0),
        graphics_next: AtomicUsize::new(0),
        active_compute: AtomicUsize::new(0),
        max_compute,
        amd_drawn_roots,
        drawn,
        done: AtomicU64::new(0),
        reused_blobs: AtomicU64::new(0),
        compiled_new: AtomicU64::new(0),
        skipped_bad: AtomicU64::new(0),
        failed: AtomicU64::new(0),
        total_to_process: remaining,
        finished_lock: Mutex::new(false),
        finished_cv: Condvar::new(),
    });

    let work_for_crash = work.clone();
    super::make::set_precompile_on_lost(move |p| {
        if p.is_compute() {
            work_for_crash.active_compute.fetch_sub(1, Ordering::Release);
        }
        work_for_crash.failed.fetch_add(1, Ordering::Relaxed);
        work_for_crash.mark_done();
        let replacement = work_for_crash.clone();
        let _ = std::thread::Builder::new()
            .name("larp-precompile-rep".into())
            .spawn(move || run_compile_worker(replacement));
    });
    super::make::precompile_guard_start();

    for w in 0..workers {
        let w_arc = work.clone();
        let _ = std::thread::Builder::new()
            .name(format!("larp-precompile-c{w}"))
            .spawn(move || run_compile_worker(w_arc));
    }

    let mut last_flush = Instant::now();
    loop {
        let guard = work.finished_lock.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            break;
        }
        let (guard, _) = work
            .finished_cv
            .wait_timeout(guard, Duration::from_secs(2))
            .unwrap_or_else(|e| e.into_inner());
        let finished = *guard;
        drop(guard);

        let done = work.done.load(Ordering::Relaxed);
        let reused = work.reused_blobs.load(Ordering::Relaxed);
        let compiled = work.compiled_new.load(Ordering::Relaxed);
        let failed = work.failed.load(Ordering::Relaxed);
        let queued_writes = super::blobs::queued_writes();
        let elapsed = compile_start.elapsed().as_secs_f64().max(0.001);
        let rate = done as f64 / elapsed;
        let eta = if rate > 0.0 { (remaining.saturating_sub(done)) as f64 / rate } else { 0.0 };
        println!(
            "[2/2 pso]      {done:>6} / {remaining:<6} | reused {reused:<6} | new {compiled:<5} | fail {failed} | {rate:6.1}/s | io_q {queued_writes:<4} | ETA {}",
            format_eta(eta)
        );

        if last_flush.elapsed() >= Duration::from_secs(30) {
            let _ = super::manifest::flush();
            last_flush = Instant::now();
        }
        if finished {
            break;
        }
    }

    // Wait for all parallel blob writers to commit to disk before writing the
    // final warm manifest.
    super::blobs::flush_all();
    if let Some(Err(e)) = super::manifest::flush() {
        tracing::warn!(error = %e, "precompile: failed to flush warm manifest");
    }

    let stats = PrecompileStats {
        total_pipelines,
        unique_shaders: unique_count,
        manifest_skipped,
        reused_blobs: work.reused_blobs.load(Ordering::Relaxed),
        compiled_new: work.compiled_new.load(Ordering::Relaxed),
        skipped_bad: work.skipped_bad.load(Ordering::Relaxed),
        failed: work.failed.load(Ordering::Relaxed),
        translate_ms,
        compile_ms: compile_start.elapsed().as_millis() as u64,
        total_ms: total_start.elapsed().as_millis() as u64,
    };
    println!(
        "precompile     done in {:.2}s: total={} manifest_skipped={} reused_blobs={} compiled_new={} skipped_bad={} failed={}",
        stats.total_ms as f64 / 1000.0,
        stats.total_pipelines,
        stats.manifest_skipped,
        stats.reused_blobs,
        stats.compiled_new,
        stats.skipped_bad,
        stats.failed,
    );
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_eta_renders_seconds_minutes_and_hours() {
        assert_eq!(format_eta(0.0), "0s");
        assert_eq!(format_eta(42.4), "42s");
        assert_eq!(format_eta(125.0), "2m 05s");
        assert_eq!(format_eta(3661.0), "1h 01m 01s");
    }
}
