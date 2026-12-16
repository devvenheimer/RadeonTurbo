use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::detect::GpuInfo;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum UpscalerMode {
    Fsr,
    Off,
}

impl UpscalerMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fsr => "AMD FSR",
            Self::Off => "Off (Native)",
        }
    }
    pub fn env_value(self) -> &'static str {
        match self {
            Self::Fsr => "fsr",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum FsrScale {
    NativeAA,
    UltraQuality,
    Quality,
    Scale90,
    Scale83,
    Adaptive,
}

impl FsrScale {
    pub const ALL: [Self; 6] = [
        Self::NativeAA,
        Self::UltraQuality,
        Self::Quality,
        Self::Scale90,
        Self::Scale83,
        Self::Adaptive,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::NativeAA => "Native AA (100%)",
            Self::UltraQuality => "Ultra Quality (77%)",
            Self::Quality => "Quality (67%)",
            Self::Scale90 => "90% Scale",
            Self::Scale83 => "83% Scale (1600x896)",
            Self::Adaptive => "Adaptive",
        }
    }
    pub fn env_value(self) -> &'static str {
        match self {
            Self::NativeAA => "native",
            Self::UltraQuality => "ultra quality",
            Self::Quality => "quality",
            Self::Scale90 => "0.9",
            Self::Scale83 => "0.833",
            Self::Adaptive => "adaptive",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    pub game_dir: String,
    pub resolution: String,
    pub upscaler: UpscalerMode,
    pub fsr_scale: FsrScale,
    pub fsr_version: String,
    pub frame_rate: u32,
    pub frame_gen: bool,
    pub ray_tracing: bool,
    pub reflection_fix: bool,
    pub anti_lag_2: bool,
    pub trainer: bool,
    pub skip_intro: bool,
    pub stream_budget_custom: bool,
    pub stream_budget_mb: u32,
    pub recording_workers: String,
    pub gpu_timing: bool,
    pub close_on_launch: bool,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            game_dir: String::new(),
            resolution: "1920x1080".into(),
            upscaler: UpscalerMode::Fsr,
            fsr_scale: FsrScale::NativeAA,
            fsr_version: "3.1.6".into(),
            frame_rate: 60,
            frame_gen: false,
            ray_tracing: false,
            reflection_fix: true,
            anti_lag_2: true,
            trainer: true,
            skip_intro: true,
            stream_budget_custom: false,
            stream_budget_mb: 3200,
            recording_workers: "8".into(),
            gpu_timing: false,
            close_on_launch: true,
        }
    }
}

impl LauncherConfig {
    pub fn apply_recommended_for_gpu(&mut self, gpu: &GpuInfo) {
        self.resolution = "1920x1080".into();
        self.upscaler = UpscalerMode::Fsr;
        self.fsr_scale = FsrScale::NativeAA;
        self.frame_rate = 60;
        self.frame_gen = false;
        self.anti_lag_2 = true;
        self.reflection_fix = true;
        self.recording_workers = "8".into();

        if gpu.rdna_hint == "RDNA 4" {
            self.fsr_version = "default".into();
            self.ray_tracing = gpu.vram_mb >= 12000;
            self.stream_budget_custom = false;
        } else if gpu.vram_mb >= 11500 && gpu.rdna_hint != "RDNA 1" {
            self.fsr_version = "3.1.6".into();
            self.ray_tracing = false; // Max FPS by default; user can toggle RT On
            self.stream_budget_custom = false;
        } else {
            // 8-10 GB RDNA1/2/3 (e.g. RX 6600)
            self.fsr_version = "3.1.6".into();
            self.ray_tracing = false;
            self.stream_budget_custom = false;
            self.stream_budget_mb = 3200;
        }
    }

    pub fn load(root: &Path, gpu: &GpuInfo) -> Self {
        let json_path = root.join("launcher.json");
        let mut cfg = if let Ok(text) = std::fs::read_to_string(&json_path) {
            serde_json::from_str::<Self>(&text).unwrap_or_else(|_| {
                let mut d = Self::default();
                d.apply_recommended_for_gpu(gpu);
                d
            })
        } else {
            let mut d = Self::default();
            d.apply_recommended_for_gpu(gpu);
            d
        };

        // Always sync game_dir from game-dir.txt if launcher.json had none.
        if cfg.game_dir.trim().is_empty() {
            if let Ok(gd) = std::fs::read_to_string(root.join("game-dir.txt")) {
                if let Some(first) = gd.lines().next() {
                    cfg.game_dir = first.trim().trim_matches('"').to_string();
                }
            }
        }
        cfg
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(root.join("launcher.json"), json).map_err(|e| e.to_string())?;

        // Keep game-dir.txt in sync so existing CLI scripts also work seamlessly.
        let trimmed = self.game_dir.trim().trim_matches('"');
        if !trimmed.is_empty() {
            std::fs::write(root.join("game-dir.txt"), format!("{trimmed}\r\n"))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn title_exe(&self) -> PathBuf {
        PathBuf::from(self.game_dir.trim().trim_matches('"')).join("game_scarlett_master.exe")
    }

    pub fn game_dir_valid(&self) -> bool {
        !self.game_dir.trim().is_empty() && self.title_exe().is_file()
    }

    /// Build the exact `LARP_*` environment map matching `Series-S-1080p.ps1`.
    pub fn build_env(&self, root: &Path, precompile: bool) -> BTreeMap<String, String> {
        let bin = root.join("bin");
        let mut env = BTreeMap::new();
        env.insert("LARP_CACHE_DIR".into(), root.join("cache").to_string_lossy().into_owned());
        env.insert("LARP_DATA_DIR".into(), root.join("data").to_string_lossy().into_owned());
        env.insert("LARP_FSR_PATH".into(), bin.join("fsr").to_string_lossy().into_owned());
        env.insert("LARP_DLSS_PATH".into(), bin.join("dlss").to_string_lossy().into_owned());
        env.insert("LARP_FRAME_RATE".into(), self.frame_rate.to_string());
        env.insert("LARP_DS_TRIGGERS".into(), "1".into());
        env.insert("LARP_PROMPTS".into(), "auto".into());
        env.insert("LARP_TRAINER".into(), if self.trainer { "1" } else { "0" }.into());
        env.insert("LARP_AUDIO_LOCK".into(), "1".into());
        env.insert("LARP_DSP_REVERB".into(), "0".into());
        env.insert("LARP_NO_MODS".into(), "1".into());
        env.insert("LARP_ANTILAG2".into(), if self.anti_lag_2 { "1" } else { "0" }.into());
        env.insert("LARP_PIPELINE_WAIT_MS".into(), "8".into());
        env.insert("LARP_DSTORAGE_STAGING_MB".into(), "64".into());
        env.insert("LARP_OPT_RECORD_PRIORITY".into(), "1".into());
        env.insert("LARP_TEX_COMPACT".into(), "1".into());
        env.insert("LARP_TEXTURE_AT_CACHE".into(), "1".into());
        env.insert("LARP_COPY_MEMO".into(), "1".into());
        env.insert("LARP_RESOLUTION".into(), self.resolution.clone());
        env.insert("LARP_UPSCALER".into(), self.upscaler.env_value().into());
        let scale = match self.upscaler {
            UpscalerMode::Fsr => self.fsr_scale.env_value(),
            UpscalerMode::Off => "1/1",
        };
        env.insert("LARP_UPSCALER_SCALE".into(), scale.into());
        env.insert("LARP_FRAME_GENERATION".into(), if self.frame_gen { "2x" } else { "off" }.into());
        env.insert("LARP_FSR_PROXY".into(), "0".into());
        env.insert("LARP_NO_RT".into(), if self.ray_tracing { "0" } else { "1" }.into());
        env.insert("LARP_AMBIENT_REFLECT_FIX".into(), if self.reflection_fix { "1" } else { "0" }.into());
        env.insert("LARP_CARD_TIMES".into(), if self.gpu_timing && !precompile { "1" } else { "0" }.into());
        env.insert("LARP_PRELOAD_THREADS".into(), "12".into());
        env.insert("LARP_PIPELINE_HOLD_PRIORITY".into(), "normal".into());
        env.insert("MIMALLOC_PURGE_DELAY".into(), "10".into());
        env.insert("LARP_ONE_QUEUE".into(), "0".into());
        if self.recording_workers != "auto" {
            env.insert("LARP_SUBRENDER_WORKERS".into(), self.recording_workers.clone());
        }
        // Scaling should not change compute warm-up or the AMD graphics layout.
        // The renderer gates these on safe dispatch waits and AMD hardware respectively.
        env.insert("LARP_DEFER_CACHED_COMPUTE".into(), "history".into());
        env.insert("LARP_AMD_DRAWN_ROOTS".into(), "1".into());
        if !self.fsr_version.trim().is_empty() && !self.fsr_version.eq_ignore_ascii_case("default") {
            env.insert("LARP_FSR_VERSION".into(), self.fsr_version.trim().to_string());
        }
        env
    }

    pub fn build_args(&self, precompile: bool) -> Vec<String> {
        if precompile {
            return vec!["precompile".into(), "--jobs".into(), "12".into()];
        }

        let mut args = vec![
            "run".into(),
            self.title_exe().to_string_lossy().into_owned(),
            "--console".into(),
            "series-s".into(),
        ];
        if self.stream_budget_custom && self.stream_budget_mb > 0 {
            args.push("--stream-budget".into());
            args.push(self.stream_budget_mb.to_string());
        }
        args.push("--execute".into());
        if self.skip_intro {
            args.push("--".into());
            args.push("-skipToIIS".into());
        }
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_env_matches_series_s_profile() {
        let cfg = LauncherConfig::default();
        assert!(cfg.game_dir.is_empty());
        let root = Path::new("runtime folder");
        let env = cfg.build_env(root, false);
        assert_eq!(Path::new(&env["LARP_CACHE_DIR"]), root.join("cache"));
        assert_eq!(Path::new(&env["LARP_FSR_PATH"]), root.join("bin").join("fsr"));
        assert_eq!(env.get("LARP_NO_RT").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_AMBIENT_REFLECT_FIX").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_UPSCALER").map(String::as_str), Some("fsr"));
        assert_eq!(env.get("LARP_UPSCALER_SCALE").map(String::as_str), Some("native"));
        assert_eq!(env["LARP_FRAME_GENERATION"], "off");
        assert_eq!(env.get("LARP_FSR_VERSION").map(String::as_str), Some("3.1.6"));
        assert_eq!(env.get("LARP_AMD_DRAWN_ROOTS").map(String::as_str), Some("1"));
        let args = cfg.build_args(false);
        assert!(args.contains(&"--execute".to_string()));
        assert!(args.contains(&"-skipToIIS".to_string()));
    }

    #[test]
    fn scaling_preserves_pipeline_settings_for_play_and_precompile() {
        let root = Path::new("runtime folder");
        for ray_tracing in [false, true] {
            for frame_gen in [false, true] {
                let mut cfg = LauncherConfig {
                    ray_tracing,
                    frame_gen,
                    ..LauncherConfig::default()
                };
                let mut expected = cfg.build_env(root, false);
                assert_eq!(expected["LARP_DEFER_CACHED_COMPUTE"], "history");
                assert_eq!(expected["LARP_AMD_DRAWN_ROOTS"], "1");
                for upscaler in [UpscalerMode::Fsr, UpscalerMode::Off] {
                    cfg.upscaler = upscaler;
                    for scale in FsrScale::ALL {
                        cfg.fsr_scale = scale;
                        expected.insert("LARP_UPSCALER".into(), upscaler.env_value().into());
                        let factor = if upscaler == UpscalerMode::Off { "1/1" } else { scale.env_value() };
                        expected.insert("LARP_UPSCALER_SCALE".into(), factor.into());
                        for precompile in [false, true] {
                            assert_eq!(cfg.build_env(root, precompile), expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn precompile_omits_game_launch_options() {
        let cfg = LauncherConfig {
            stream_budget_custom: true,
            ..LauncherConfig::default()
        };
        assert_eq!(cfg.build_args(true), ["precompile", "--jobs", "12"]);
    }

    #[test]
    fn frame_generation_uses_double_rate() {
        let cfg = LauncherConfig {
            frame_gen: true,
            ..LauncherConfig::default()
        };
        let env = cfg.build_env(Path::new("runtime folder"), false);
        assert_eq!(env["LARP_FRAME_GENERATION"], "2x");
    }

    #[test]
    fn native_mode_ignores_saved_fsr_scale() {
        let cfg = LauncherConfig {
            upscaler: UpscalerMode::Off,
            fsr_scale: FsrScale::Quality,
            ..LauncherConfig::default()
        };
        let env = cfg.build_env(Path::new("runtime folder"), false);
        assert_eq!(env["LARP_UPSCALER"], "off");
        assert_eq!(env["LARP_UPSCALER_SCALE"], "1/1");
    }
}
