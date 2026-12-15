//! Optional first-run installer. Only release builds with a pinned archive can download.
use crate::theme::{Art, MINT, MUTED, PEACH, TEXT, bold};
use eframe::egui::*;
use sha2::{Digest, Sha256};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

const URL: &str = "https://github.com/devvenheimer/RadeonTurbo/releases/download/v0.1.0-preview.1/RadeonTurbo-Windows-x64.zip";
const SHA: Option<&str> = option_env!("RADEONTURBO_ZIP_SHA256");
const LIMIT: u64 = 160 * 1024 * 1024;
const REQUIRED: &[&str] = &[
    "RadeonTurbo.exe",
    "bin/Series-S-Renderer/Rat.exe",
    "bin/Series-S-Renderer/D3D12/D3D12Core.dll",
    "bin/fsr/amd_fidelityfx_loader_dx12.dll",
    "bin/fsr/amd_fidelityfx_upscaler_dx12.dll",
    "bin/fsr/amd_fidelityfx_framegeneration_dx12.dll",
];

pub fn root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("RadeonTurbo"))
}

fn complete(target: &Path) -> bool {
    REQUIRED.iter().all(|p| target.join(p).is_file())
        && std::fs::read_dir(target.join("bin/Series-S-Renderer/shader-replace")).is_ok_and(
            |mut entries| {
                entries.any(|e| {
                    e.is_ok_and(|f| {
                        f.path().extension().is_some_and(|ext| ext == "dxil") && f.path().is_file()
                    })
                })
            },
        )
}

fn install(bytes: &[u8], digest: &str, target: &Path) -> io::Result<()> {
    if !format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(digest) {
        return Err(io::Error::other(
            "SHA-256 mismatch. The download was discarded.",
        ));
    }
    if target.try_exists()? {
        return Err(io::Error::other(
            "The destination already exists. Use the portable ZIP in a new folder.",
        ));
    }
    let temp = tempfile::Builder::new()
        .prefix(".radeonturbo-")
        .tempdir_in(
            target
                .parent()
                .ok_or_else(|| io::Error::other("Invalid destination"))?,
        )?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut remaining = 512 * 1024 * 1024u64;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let path = file
            .enclosed_name()
            .ok_or_else(|| io::Error::other("Invalid ZIP path"))?;
        if file.is_symlink() || file.name().contains(':') || file.size() > remaining {
            return Err(io::Error::other("Invalid ZIP entry"));
        }
        let out = temp.path().join(path);
        if file.is_dir() {
            std::fs::create_dir_all(out)?;
            continue;
        }
        std::fs::create_dir_all(out.parent().unwrap())?;
        let mut dest = std::fs::File::create_new(out)?;
        let size = file.size();
        if io::copy(&mut file.take(size + 1), &mut dest)? != size {
            return Err(io::Error::other("Invalid file size"));
        }
        remaining -= size;
    }
    if !complete(temp.path()) {
        return Err(io::Error::other("Incomplete runtime package"));
    }
    // Same volume, published as one directory. Windows refuses an existing directory.
    std::fs::rename(temp.path(), target)
}

fn download(target: &Path, report: impl Fn(String)) -> Result<(), String> {
    let hash = SHA
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or("This build has no pinned ZIP. Please use the portable release.")?;
    let response = ureq::AgentBuilder::new()
        .https_only(true)
        .timeout(Duration::from_secs(600))
        .timeout_connect(Duration::from_secs(20))
        .build()
        .get(URL)
        .call()
        .map_err(|_| "Could not download from GitHub. Check your connection and try again.")?;
    let total = response
        .header("Content-Length")
        .and_then(|n| n.parse::<u64>().ok());
    let mut src = response.into_reader().take(LIMIT + 1);
    let mut buf = [0; 64 * 1024];
    let mut data = Vec::new();
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|_| "Download interrupted. Please retry.")?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() as u64 > LIMIT {
            return Err("Download exceeds size limit".into());
        }
        if data.len() / 524288 != (data.len() - n) / 524288 {
            let mb = data.len() as f64 / 1048576.0;
            report(match total {
                Some(t) => format!("Downloading   {mb:.1} / {:.1} MiB", t as f64 / 1048576.0),
                None => format!("Downloading   {mb:.1} MiB"),
            });
        }
    }
    report("Verifying SHA-256 and installing…".into());
    install(&data, hash, target).map_err(|e| e.to_string())
}

enum Event {
    Progress(String),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Setup {
    worker: Option<Receiver<Event>>,
    message: String,
}

impl Setup {
    pub fn needed() -> bool {
        !root().is_some_and(|p| complete(&p))
    }

    pub fn show(&mut self, ctx: &Context, art: &Art) -> bool {
        if let Some(rx) = &self.worker {
            loop {
                match rx.try_recv() {
                    Ok(Event::Progress(s)) => self.message = s,
                    Ok(Event::Done(Ok(()))) => return true,
                    Err(TryRecvError::Empty) => break,
                    event => {
                        self.message = match event {
                            Ok(Event::Done(Err(e))) => e,
                            _ => "Installation interrupted. Please retry.".into(),
                        };
                        self.worker = None;
                        break;
                    }
                }
            }
        }
        CentralPanel::default().frame(Frame::new().inner_margin(26)).show(ctx, |ui| {
            art.background(ui.painter(), ui.max_rect().expand(26.));
            let (banner, _) = ui.allocate_exact_size(vec2(ui.available_width(), 145.), Sense::hover());
            art.banner(ui.painter(), banner);
            ui.painter().text(banner.left_center() + vec2(24., -15.), Align2::LEFT_CENTER, "RadeonTurbo", bold(32.), TEXT);
            ui.painter().text(banner.left_center() + vec2(25., 22.), Align2::LEFT_CENTER, "WINDOWS  /  x64     •     PREVIEW 1", bold(13.), MINT);
            ui.add_space(25.);
            ui.label(RichText::new("Install the Windows runtime").font(bold(21.)));
            ui.add_space(8.);
            ui.label("Download the renderer, shaders and libraries from GitHub and verify their SHA-256 before installation.");
            ui.label("You’ll select your own game files in Settings. No game files are downloaded.");
            ui.add_space(14.);
            let Some(target) = root() else {
                ui.colored_label(PEACH, "Local application data unavailable. Use the portable ZIP.");
                return;
            };
            ui.colored_label(MUTED, format!("Install folder   {}", target.display()));
            ui.add_space(18.);
            let busy = self.worker.is_some();
            let (button, _) = ui.allocate_exact_size(vec2(260., 46.), Sense::hover());
            if art.primary(ui, button, if busy { "Installing…" } else { "Download & install" }, !busy, false) {
                if target.exists() {
                    self.message = "This folder already exists. To keep your files safe, extract the ZIP into a new folder.".into();
                    return;
                }
                let (tx, rx) = channel();
                self.worker = Some(rx);
                self.message = "Connecting to GitHub…".into();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = download(&target, |s| {
                        let _ = tx.send(Event::Progress(s));
                        ctx.request_repaint();
                    });
                    let _ = tx.send(Event::Done(result));
                    ctx.request_repaint();
                });
            }
            ui.add_space(10.);
            ui.colored_label(if busy { MINT } else { PEACH }, &self.message);
            ui.hyperlink_to("Get the portable ZIP instead", URL);
        });
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn package(names: &[&str]) -> (Vec<u8>, String) {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"fixture").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        (bytes, hash)
    }

    #[test]
    fn first_run_waits_for_user_and_recovers_from_a_failed_download() {
        let ctx = Context::default();
        let art = Art::load(&ctx, crate::theme::icon());
        let mut setup = Setup::default();
        let frame = || RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780., 500.))),
            ..Default::default()
        };
        let _ = ctx.run(frame(), |ctx| assert!(!setup.show(ctx, &art)));
        assert!(setup.worker.is_none());
        let (tx, rx) = channel();
        setup.worker = Some(rx);
        tx.send(Event::Done(Err("offline".into()))).unwrap();
        let _ = ctx.run(frame(), |ctx| assert!(!setup.show(ctx, &art)));
        assert_eq!(setup.message, "offline");
        assert!(setup.worker.is_none());
    }

    #[test]
    fn verifies_then_installs_once_and_preserves_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("RadeonTurbo");
        let mut files = REQUIRED.to_vec();
        files.push("bin/Series-S-Renderer/shader-replace/example.dxil");
        let (bytes, hash) = package(&files);
        assert!(install(&bytes, &"0".repeat(64), &target).is_err());
        assert!(!target.exists());
        install(&bytes, &hash, &target).unwrap();
        assert!(complete(&target));
        std::fs::write(target.join("launcher.json"), b"user").unwrap();
        assert!(install(&bytes, &hash, &target).is_err());
        assert_eq!(
            std::fs::read(target.join("launcher.json")).unwrap(),
            b"user"
        );
    }

    #[test]
    fn refuses_incomplete_and_unsafe_archives_without_partial_installs() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("RadeonTurbo");
        for name in ["../outside", "file:stream", "RadeonTurbo.exe"] {
            let (bytes, hash) = package(&[name]);
            assert!(install(&bytes, &hash, &target).is_err());
            assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        }
    }

    #[test]
    #[ignore = "requires the release ZIP and its pinned hash"]
    fn release_install() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("RadeonTurbo");
        if let Some(path) = std::env::var_os("RADEONTURBO_TEST_ZIP") {
            install(&std::fs::read(path).unwrap(), SHA.unwrap(), &target).unwrap();
        } else {
            download(&target, |s| println!("{s}")).unwrap();
        }
        assert!(complete(&target));
        assert_eq!(crate::detect::count_shader_replacements(&target), 131);
    }
}
