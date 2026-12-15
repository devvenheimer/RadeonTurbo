//! `larp precompile`: headless two-phase shader & D3D12 PSO precompiler.
//!
//! Reads the catalog of pipelines recorded by prior runs (`created-pipelines.bin`
//! and `created-shaders.bin`) without loading the game executable, translates
//! all unique shaders in parallel, compiles only missing D3D12 PSO blobs via
//! the shared RX 6600 device, and writes `warm-manifest-v1.bin` matching this
//! `larp.exe` binary's exact identity.

use std::path::PathBuf;

use anyhow::{Result, anyhow};

fn pipelines_dir(cfg: &larp_core::Config) -> Result<PathBuf> {
    if let Some(env_dir) = std::env::var_os("LARP_PIPELINE_CACHE_DIR") {
        let dir = PathBuf::from(env_dir);
        if !dir.as_os_str().is_empty() {
            return larp_core::config::cache_dir_at(&dir).map_err(Into::into);
        }
    }
    cfg.cache_subdir("pipelines").map_err(Into::into)
}

pub fn run(jobs: Option<usize>, max_compute: Option<usize>) -> Result<()> {
    let cfg = larp_core::Config::load()?;
    let shaders = cfg.cache_subdir("shaders")?;
    let pipelines = pipelines_dir(&cfg)?;
    larp_gpu::pipeline::use_pipeline_cache(pipelines);
    larp_gpu::shader_cache::use_shader_cache(shaders);
    larp_gpu::shader_replace::open().map_err(anyhow::Error::msg)?;
    larp_gpu::pipeline::precompile(jobs, max_compute).map_err(|e| anyhow!(e))?;
    Ok(())
}
