# Contributing to RadeonTurbo

Keep each pull request focused on one fix, feature, or measurable optimization. Search existing issues and pull requests for overlapping work. Describe the problem, how to reproduce it, what changed, and how you checked the result.

## Build and test

Follow the [build instructions](README.md#building-from-source) for Windows x64, Rust, MSVC, the Windows SDK, and FidelityFX. Run the relevant checks from the repository root.

For renderer or shared runtime changes, run the workspace checks and build the release executable.

```powershell
cargo test --workspace --locked
cargo check --workspace --features diagnostics --locked
cargo build --release -p larp
```

For GPU changes, the focused library suite is useful during development.

```powershell
cargo test -p larp-gpu --lib --locked
```

The launcher is a separate Cargo workspace. Test and build it explicitly for launcher changes.

```powershell
cargo test --manifest-path launcher/Cargo.toml --locked
cargo build --release --manifest-path launcher/Cargo.toml
```

Add a regression test for a bug fix where practical. Report the commands you ran, their results, and anything you could not check. Distinguish unit tests, compilation, and in-game testing. For a documentation change, verify links and check examples against the corresponding code.

## Hardware and performance evidence

- Gate hardware-specific workarounds on the relevant capability, adapter, or platform. Preserve the fallback path and test it where possible.
- For in-game results, record the GPU, VRAM, driver, OS, CPU, console profile, resolution, scaling, ray tracing, frame generation, and relevant overrides. Include a short reproduction procedure.
- Compare the same scene, save, settings, cache state, and sampling duration before and after a performance change. Report the number of windows and relevant measurements such as median FPS, p99 frame time, preparation time, or VRAM usage against budget. Flag regressions and separate cold-cache runs from warm ones.
- For Direct3D 12 changes, check the debug layer for validation errors. For device removal, include relevant DRED diagnostics when available. Review [troubleshooting](docs/troubleshooting-and-crashes.md) before sharing logs and remove personal information.

## Cache compatibility

State the cache impact in the pull request and explain which entries need rebuilding.

| Impact | Meaning |
|---|---|
| `NONE` | Existing translations and pipeline blobs remain valid. |
| `PARTIAL` | Only identified shaders, pipelines, or configurations need rebuilding. |
| `FULL` | An entire cache must be regenerated. Identify the affected cache. |

Review edits to `crates/larp-shader/`, `shaders/`, [shader cache logic](crates/larp-gpu/src/shader_cache.rs), and pipeline keys for stale reuse. Register new translator source modules in [`larp_shader::sources()`](crates/larp-shader/src/lib.rs). The per-program rule data in `emit/by_hash/*.rs` and `emit/sites/table.rs` is tracked separately. Test both a cold build and reuse of a populated cache when changing cache behavior.

Keep native Windows PSO blobs scoped by **adapter, driver version, and PIX mode**. Ignore legacy unscoped blobs. If identity is incomplete, reuse blobs only in memory. Keep the [blob isolation tests](crates/larp-gpu/src/pipeline/blobs/tests.rs) passing, including `legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory`.

## Shader verification

1. Identify the affected programs, stages, and variants. Check wave32 and wave64 behavior, including divergent control flow and quad masks. Cover extended-heap and `no-ray-queries` paths when applicable.
2. Validate emitted DXIL and test pipeline creation. For local shader inputs, run `Rat.exe translate --validate --pipelines --jobs 8 "<shader-input-path>"`. Record skipped inputs, compiler failures, and refused pipelines.
3. Compare output against the original under matched conditions. Report mismatch counts and numerical error for equivalent replacements. For a deliberate visual fix, explain the expected difference and check neighboring scenes or effects.
4. For Radeon performance claims, include GPU timings and, when available, driver-cache ELF measurements of VGPRs, occupancy, and scratch bytes. Only claim zero scratch for variants you inspected. Label untested paths explicitly.

## Licensing and files

By submitting a contribution, you agree to license it under [GPL-3.0-or-later](LICENSE). Submit only material you have the right to contribute. Preserve upstream attribution and license notices.

Keep game files and assets, proprietary code or SDKs, keys, dumps, compiled binaries, generated caches, and links to unauthorized game copies out of the repository. Share minimal reproduction steps and sanitized diagnostics instead.
