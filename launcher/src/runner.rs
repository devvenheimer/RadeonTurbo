use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::LauncherConfig;
use crate::detect::RuntimeStatus;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default)]
pub struct CompileProgress {
    pub running: bool,
    pub task_name: String,
    pub stage_label: String,
    pub fraction: f32,
    pub summary: Option<String>,
    pub exit_code: Option<i32>,
    pub lines: Vec<String>,
    pub pid: Option<u32>,
}

impl CompileProgress {
    fn push_line(&mut self, raw: String) {
        let line = strip_ansi(&raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        // Parse `[1/2 shaders] 15273 / 19508` and `[2/2 pso] 66431 / 84555`
        if let Some((done, total)) = parse_slash_progress(trimmed, "[1/2 shaders]") {
            self.stage_label = format!("Stage 1/2: Shaders ({done} / {total})");
            self.fraction = 0.35 * (done as f32 / total.max(1) as f32);
        } else if let Some((done, total)) = parse_slash_progress(trimmed, "[2/2 pso]") {
            self.stage_label = format!("Stage 2/2: Pipelines ({done} / {total})");
            self.fraction = 0.35 + 0.65 * (done as f32 / total.max(1) as f32);
        } else if trimmed.starts_with("precompile") && trimmed.contains("done in") {
            self.stage_label = "Precompile complete".into();
            self.fraction = 1.0;
            self.summary = Some(trimmed.to_string());
        } else if trimmed.contains("BENCH_TOUR complete") {
            self.stage_label = "Benchmark complete".into();
            self.fraction = 1.0;
            self.summary = Some(trimmed.to_string());
        } else if trimmed.contains("usable=") && trimmed.contains("refused=") {
            if let Some(idx) = trimmed.find("usable=") {
                self.summary = Some(trimmed[idx..].to_string());
            }
        }

        self.lines.push(line);
        if self.lines.len() > 500 {
            let drain = self.lines.len() - 500;
            self.lines.drain(0..drain);
        }
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for nc in chars.by_ref() {
                if nc.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

fn parse_slash_progress(line: &str, prefix: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix(prefix)?.trim();
    let mut parts = rest.split_whitespace();
    let cur: u64 = parts.next()?.parse().ok()?;
    if parts.next()? != "/" {
        return None;
    }
    let total: u64 = parts.next()?.parse().ok()?;
    Some((cur, total))
}

fn timestamp_tag() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn launch_game(status: &RuntimeStatus, cfg: &LauncherConfig) -> Result<u32, String> {
    if !status.larp_exists {
        return Err(format!("Missing renderer binary: {}", status.larp_exe.display()));
    }
    if !cfg.game_dir_valid() {
        return Err("Game folder is not set or missing game_scarlett_master.exe. Set it in Settings.".into());
    }
    let logs_dir = status.root.join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let log_path = logs_dir.join(format!("launcher-play-{}.log", timestamp_tag()));
    let log_file = File::create(&log_path).map_err(|e| format!("Failed to create log: {e}"))?;
    let log_err = log_file.try_clone().map_err(|e| format!("Failed to clone log handle: {e}"))?;

    let mut cmd = Command::new(&status.larp_exe);
    cmd.current_dir(&status.root)
        .args(cfg.build_args(false))
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .creation_flags(CREATE_NO_WINDOW);

    // Strip any inherited LARP_* variables for clean process-local overrides.
    for (k, _) in std::env::vars() {
        if k.starts_with("LARP_") {
            cmd.env_remove(k);
        }
    }
    for (k, v) in cfg.build_env(&status.root, false) {
        cmd.env(k, v);
    }

    let child = cmd.spawn().map_err(|e| format!("Failed to start Rat.exe: {e}"))?;
    Ok(child.id())
}

pub fn start_precompile(
    status: &RuntimeStatus,
    cfg: &LauncherConfig,
    state: Arc<Mutex<CompileProgress>>,
    repaint: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    if !status.larp_exists {
        return Err(format!("Missing renderer binary: {}", status.larp_exe.display()));
    }
    if !cfg.game_dir_valid() {
        return Err("Game folder is not set or missing game_scarlett_master.exe. Set it in Settings.".into());
    }

    let mut cmd = Command::new(&status.larp_exe);
    cmd.current_dir(&status.root)
        .args(cfg.build_args(true))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    for (k, _) in std::env::vars() {
        if k.starts_with("LARP_") {
            cmd.env_remove(k);
        }
    }
    for (k, v) in cfg.build_env(&status.root, true) {
        cmd.env(k, v);
    }

    let child = cmd.spawn().map_err(|e| format!("Failed to start precompile: {e}"))?;
    spawn_stream_readers(child, "Shader Precompile", &status.root, state, repaint);
    Ok(())
}

pub fn start_benchmark(
    status: &RuntimeStatus,
    state: Arc<Mutex<CompileProgress>>,
    repaint: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    let script = status.root.join("Benchmark-Tour.ps1");
    if !script.is_file() {
        return Err(format!("Missing benchmark script: {}", script.display()));
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.current_dir(&status.root)
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script.to_string_lossy(),
            "-Label",
            "launcher-tour",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let child = cmd.spawn().map_err(|e| format!("Failed to start benchmark: {e}"))?;
    spawn_stream_readers(child, "7-Spot Benchmark", &status.root, state, repaint);
    Ok(())
}

fn spawn_stream_readers(
    mut child: Child,
    task_name: &str,
    root: &Path,
    state: Arc<Mutex<CompileProgress>>,
    repaint: impl Fn() + Send + Sync + 'static,
) {
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let repaint = Arc::new(repaint);

    {
        let mut s = state.lock().unwrap();
        s.running = true;
        s.task_name = task_name.into();
        s.stage_label = format!("Starting {task_name}...");
        s.fraction = 0.02;
        s.summary = None;
        s.exit_code = None;
        s.pid = Some(pid);
        s.lines.clear();
        s.lines.push(format!("=== {task_name} started (PID {pid}) ==="));
    }
    repaint();

    let log_path = root
        .join("logs")
        .join(format!("launcher-compile-{}.log", timestamp_tag()));
    let _ = std::fs::create_dir_all(root.join("logs"));
    let log_file = Arc::new(Mutex::new(File::create(log_path).ok()));

    if let Some(out) = stdout {
        let st = Arc::clone(&state);
        let rp = Arc::clone(&repaint);
        let lf = Arc::clone(&log_file);
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut guard) = lf.lock() {
                    if let Some(f) = guard.as_mut() {
                        let _ = writeln!(f, "{line}");
                    }
                }
                if let Ok(mut s) = st.lock() {
                    s.push_line(line);
                }
                rp();
            }
        });
    }

    if let Some(err) = stderr {
        let st = Arc::clone(&state);
        let rp = Arc::clone(&repaint);
        let lf = Arc::clone(&log_file);
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut guard) = lf.lock() {
                    if let Some(f) = guard.as_mut() {
                        let _ = writeln!(f, "{line}");
                    }
                }
                if let Ok(mut s) = st.lock() {
                    s.push_line(line);
                }
                rp();
            }
        });
    }

    let st = Arc::clone(&state);
    let rp = Arc::clone(&repaint);
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        if let Ok(mut s) = st.lock() {
            s.running = false;
            s.pid = None;
            s.exit_code = Some(code);
            if code == 0 {
                s.fraction = 1.0;
                if s.stage_label.starts_with("Starting") {
                    s.stage_label = format!("{} finished", s.task_name);
                }
            } else {
                s.stage_label = format!("{} stopped (exit code {code})", s.task_name);
            }
            s.lines.push(format!("=== Exited with code {code} ==="));
        }
        rp();
    });
}

pub fn cancel_task(state: &Arc<Mutex<CompileProgress>>) {
    let pid = state.lock().ok().and_then(|s| s.pid);
    if let Some(pid) = pid {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

pub fn open_folder(path: &Path) {
    let _ = Command::new("explorer.exe").arg(path).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_precompile_progress_lines() {
        assert_eq!(
            parse_slash_progress("[1/2 shaders]   15273 / 19508  | 7634.1/s", "[1/2 shaders]"),
            Some((15273, 19508))
        );
        assert_eq!(
            parse_slash_progress("[2/2 pso]       84555 / 84555  | reused 84553", "[2/2 pso]"),
            Some((84555, 84555))
        );
        assert_eq!(strip_ansi("\x1b[32mINFO\x1b[0m ok\r"), "INFO ok");
    }
}
