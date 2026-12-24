//! The model registry, the shared cache and the downloader.

pub mod inspect;

use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use futures_util::StreamExt;
use mt_backends::{netgate::NetGate, translate::PromptStyle};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

const REGISTRY: &str = include_str!("../../../registry/models.toml");
/// Written next to a model once its hash and structure have been checked.
const MARKER: &str = ".verified";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Detect,
    TextMask,
    Ocr,
    Translate,
    Inpaint,
    /// The second model of the optional story check.
    Review,
    /// A program or library: llama-server, pdfium.
    Runtime,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

impl FileEntry {
    pub fn name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or_default()
    }
    pub fn host(&self) -> &str {
        self.url.split('/').nth(2).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub stage: Kind,
    pub license: String,
    pub license_url: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub min_memory_gb: f32,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub prompt_style: PromptStyle,
    /// `windows-x86_64` and so on; empty means every platform.
    #[serde(default)]
    pub platform: String,
    #[serde(rename = "file")]
    pub files: Vec<FileEntry>,
}

impl Entry {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RegistryFile {
    model: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub id: String,
    pub file: String,
    pub done: u64,
    pub total: u64,
}

/// `~/.manga-translator`, or `MTL_HOME`.
pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("MTL_HOME").filter(|h| !h.is_empty()) {
        return h.into();
    }
    std::env::home_dir().unwrap_or_else(|| ".".into()).join(".manga-translator")
}

pub struct Store {
    root: PathBuf,
    /// Runtimes shipped inside the app (`runtimes/<id>` next to the exe), as
    /// in the Microsoft Store package, which may not download programs.
    bundled: Option<PathBuf>,
    entries: Vec<Entry>,
}

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

impl Store {
    /// Models live in one cache shared by all projects.
    pub fn new(root: PathBuf) -> Result<Self> {
        let r: RegistryFile = toml::from_str(REGISTRY).context("registry/models.toml")?;
        let here = platform();
        let entries = r.model.into_iter().filter(|e| e.platform.is_empty() || e.platform == here).collect();
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|e| Some(e.parent()?.join("runtimes")))
            .filter(|d| d.is_dir());
        Ok(Self { root, bundled, entries })
    }

    /// Uses `dir` as the folder of bundled runtimes.
    pub fn with_bundled(mut self, dir: Option<PathBuf>) -> Self {
        self.bundled = dir;
        self
    }

    /// The bundled copy of a runtime, if the app carries one for this
    /// registry entry (its file list must match, as for a download).
    fn bundled_dir(&self, id: &str) -> Option<PathBuf> {
        let e = self.entries.iter().find(|e| e.id == id && e.stage == Kind::Runtime)?;
        let d = self.bundled.as_ref()?.join(id);
        std::fs::read_to_string(d.join(MARKER)).is_ok_and(|t| t == Self::marker_text(e)).then_some(d)
    }

    /// Whether this runtime came with the app (it cannot be deleted or replaced).
    pub fn is_bundled(&self, id: &str) -> bool {
        self.bundled_dir(id).is_some()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn entry(&self, id: &str) -> Result<&Entry> {
        self.entries.iter().find(|e| e.id == id).with_context(|| format!("`{id}` is not in the model registry"))
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.bundled_dir(id).unwrap_or_else(|| self.root.join(id))
    }

    fn marker_text(e: &Entry) -> String {
        e.files.iter().map(|f| format!("{}\n", f.sha256)).collect()
    }

    /// Installed means present, complete and checked against this registry.
    pub fn is_installed(&self, id: &str) -> bool {
        self.entry(id).is_ok_and(|e| {
            std::fs::read_to_string(self.dir(id).join(MARKER)).is_ok_and(|t| t == Self::marker_text(e))
                && (e.stage == Kind::Runtime
                    || e.files.iter().all(|f| {
                        self.dir(id).join(f.name()).metadata().is_ok_and(|m| m.len() == f.size_bytes)
                    }))
        })
    }

    /// Path of a model file: a registry ID, or a path to the user's own file.
    pub fn model_file(&self, id_or_path: &str, ext: &str) -> Result<PathBuf> {
        let p = Path::new(id_or_path);
        if p.is_absolute() {
            ensure!(p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)), "{id_or_path} is not a .{ext} file");
            ensure!(p.is_file(), "{id_or_path} does not exist");
            inspect::inspect(p).with_context(|| format!("{id_or_path} was not loaded"))?;
            return Ok(p.into());
        }
        let e = self.entry(id_or_path)?;
        ensure!(self.is_installed(id_or_path), "{} is not downloaded yet. Get it in the model manager.", e.name);
        let f = e.files.iter().find(|f| f.name().ends_with(ext)).context("registry entry has no such file")?;
        Ok(self.dir(id_or_path).join(f.name()))
    }

    /// Finds a file inside an unpacked runtime.
    pub fn runtime_file(&self, stage_id: &str, name: &str) -> Result<PathBuf> {
        ensure!(self.is_installed(stage_id), "{} is not downloaded yet.", self.entry(stage_id)?.name);
        fn find(dir: &Path, name: &str) -> Option<PathBuf> {
            let mut dirs = Vec::new();
            for e in std::fs::read_dir(dir).ok()?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.file_name().is_some_and(|n| n == name) {
                    return Some(p);
                }
            }
            dirs.iter().find_map(|d| find(d, name))
        }
        find(&self.dir(stage_id), name).with_context(|| format!("{name} is missing from {stage_id}"))
    }

    /// The runtime entry for this platform whose ID starts with `prefix`.
    pub fn runtime(&self, prefix: &str) -> Result<&Entry> {
        self.entries
            .iter()
            .find(|e| e.stage == Kind::Runtime && e.id.starts_with(prefix))
            .with_context(|| format!("{prefix} has no build for {}", platform()))
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.entry(id)?;
        ensure!(!self.is_bundled(id), "{id} comes with the app and cannot be deleted.");
        let d = self.dir(id);
        if d.exists() {
            std::fs::remove_dir_all(d)?;
        }
        Ok(())
    }

    /// Re-hashes and re-inspects every file. Used after a download, by
    /// `mtl models verify`, and to adopt files that were copied in by hand.
    pub fn verify(&self, id: &str) -> Result<()> {
        let e = self.entry(id)?;
        let dir = self.dir(id);
        let marker = dir.join(MARKER);
        if e.stage == Kind::Runtime {
            // The archive was checked before unpacking; keep a list of what came out.
            ensure!(self.is_installed(id), "{} is not installed", e.name);
            let listed = std::fs::read_to_string(dir.join(".files"))?;
            for l in listed.lines() {
                let (sha, name) = l.split_once(' ').context("damaged file list")?;
                ensure!(sha256(&dir.join(name))? == sha, "{name} has changed since it was installed");
            }
            return Ok(());
        }
        let _ = std::fs::remove_file(&marker);
        for f in &e.files {
            let p = dir.join(f.name());
            ensure!(p.is_file(), "{} is missing", f.name());
            let got = sha256(&p)?;
            ensure!(got == f.sha256, "{} does not match the registry (got {got})", f.name());
            inspect::inspect(&p).with_context(|| f.name().to_string())?;
        }
        std::fs::write(marker, Self::marker_text(e))?;
        Ok(())
    }

    /// Downloads one entry. The caller must already have shown the user the
    /// file, host, size and licence, and got a yes.
    pub async fn download(
        &self,
        id: &str,
        cancel: &CancellationToken,
        mut on: impl FnMut(Progress) + Send,
    ) -> Result<()> {
        let e = self.entry(id)?;
        if self.is_bundled(id) {
            return Ok(()); // It came with the app.
        }
        let dir = self.dir(id);
        std::fs::create_dir_all(&dir)?;
        let gate = NetGate::for_download();
        for f in &e.files {
            let dest = dir.join(f.name());
            if e.stage != Kind::Runtime && dest.metadata().is_ok_and(|m| m.len() == f.size_bytes) {
                continue; // `verify` below still hashes it.
            }
            let part = dir.join(format!("{}.part", f.name()));
            let r = fetch(&gate, f, &part, cancel, |done| {
                on(Progress { id: id.into(), file: f.name().into(), done, total: f.size_bytes })
            })
            .await;
            if let Err(err) = r {
                let _ = std::fs::remove_file(&part);
                return Err(err);
            }
            if e.stage == Kind::Runtime {
                let files = unpack(&part, f.name(), &dir)?;
                std::fs::remove_file(&part)?;
                let mut list = String::new();
                for n in files {
                    list.push_str(&format!("{} {n}\n", sha256(&dir.join(&n))?));
                }
                std::fs::write(dir.join(".files"), list)?;
            } else {
                std::fs::rename(&part, &dest)?;
            }
        }
        if e.stage == Kind::Runtime {
            std::fs::write(dir.join(MARKER), Self::marker_text(e))?;
            return Ok(());
        }
        let r = self.verify(id);
        if r.is_err() {
            // Never leave a file that failed its check where something could load it.
            for f in &e.files {
                let _ = std::fs::remove_file(dir.join(f.name()));
            }
        }
        r
    }
}

pub fn sha256(p: &Path) -> Result<String> {
    let mut f = std::fs::File::open(p).with_context(|| p.display().to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex::encode(h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

async fn fetch(
    gate: &NetGate,
    f: &FileEntry,
    part: &Path,
    cancel: &CancellationToken,
    mut on: impl FnMut(u64),
) -> Result<()> {
    let res = gate.get(&f.url.parse().context("bad registry URL")?, None).await?;
    ensure!(res.status().is_success(), "{} returned HTTP {}", f.host(), res.status().as_u16());
    let mut out = std::fs::File::create(part)?;
    let mut h = Sha256::new();
    let (mut done, mut told) = (0u64, 0u64);
    let mut body = res.bytes_stream();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("Cancelled"),
            c = body.next() => c,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.context("the download was interrupted")?;
        done += chunk.len() as u64;
        ensure!(done <= f.size_bytes, "{} is larger than the registry says", f.name());
        h.update(&chunk);
        out.write_all(&chunk)?;
        if done - told > 1 << 20 {
            told = done;
            on(done);
        }
    }
    out.sync_all()?;
    on(done);
    ensure!(done == f.size_bytes, "{} ended early ({done} of {} bytes)", f.name(), f.size_bytes);
    let got = hex::encode(h.finalize());
    ensure!(
        got == f.sha256,
        "{} failed its check and was deleted.\nexpected SHA-256 {}\ngot              {got}",
        f.name(),
        f.sha256
    );
    Ok(())
}

/// A path from an archive, or `None` if it would leave the target folder.
pub fn safe_path(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let p = Path::new(&name);
    let ok = !name.is_empty()
        && !name.contains(':')
        && p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    ok.then(|| p.components().filter(|c| matches!(c, Component::Normal(_))).collect())
}

fn unpack(archive: &Path, name: &str, dir: &Path) -> Result<Vec<String>> {
    const LIMIT: u64 = 2 << 30;
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut save = |path: &str, r: &mut dyn Read, size: u64, exec: bool| -> Result<()> {
        let rel = safe_path(path).with_context(|| format!("the archive contains an unsafe path: {path}"))?;
        total += size;
        ensure!(total < LIMIT, "the archive unpacks to more than 2 GB");
        let dest = dir.join(&rel);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let mut out = std::fs::File::create(&dest)?;
        ensure!(std::io::copy(&mut r.take(size), &mut out)? == size, "the archive is damaged");
        #[cfg(unix)]
        if exec {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
        }
        let _ = exec;
        files.push(rel.to_string_lossy().replace('\\', "/"));
        Ok(())
    };
    let f = std::fs::File::open(archive)?;
    if name.ends_with(".zip") {
        let mut z = zip::ZipArchive::new(f)?;
        for i in 0..z.len() {
            let mut e = z.by_index(i)?;
            if e.is_file() {
                let (n, s) = (e.name()?.into_owned(), e.size());
                save(&n, &mut e, s, false)?;
            }
        }
    } else {
        let mut t = tar::Archive::new(flate2::read::GzDecoder::new(f));
        let mut links = Vec::new();
        for e in t.entries()? {
            let mut e = e?;
            let n = e.path()?.to_string_lossy().into_owned();
            let kind = e.header().entry_type();
            if kind.is_file() {
                let (s, x) = (e.size(), e.header().mode()? & 0o111 != 0);
                save(&n, &mut e, s, x)?;
            } else if kind.is_symlink() {
                // Shared libraries use `libx.so -> libx.so.1`; copy instead of linking.
                let to = e.link_name()?.map(|l| l.to_string_lossy().into_owned()).unwrap_or_default();
                links.push((n, to));
            }
        }
        for _ in 0..3 {
            for (n, to) in &links {
                let (Some(n), Some(to)) = (safe_path(n), safe_path(to)) else { bail!("unsafe link in the archive") };
                let src = dir.join(n.parent().unwrap_or(Path::new(""))).join(to);
                if src.is_file() && !dir.join(&n).exists() {
                    std::fs::copy(src, dir.join(n))?;
                }
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_complete_and_pinned() {
        let r: RegistryFile = toml::from_str(REGISTRY).unwrap();
        let mut ids = std::collections::BTreeSet::new();
        for e in &r.model {
            assert!(ids.insert((&e.id, &e.platform)), "duplicate {}", e.id);
            assert!(!e.license.is_empty() && e.license_url.starts_with("https://"), "{}", e.id);
            for f in &e.files {
                assert!(f.sha256.len() == 64 && f.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{}", f.url);
                assert!(f.size_bytes > 0, "{}", f.url);
                let gate = NetGate::for_download();
                gate.check(&f.url.parse().unwrap(), false).unwrap();
                // A branch name would let the file change under the same URL.
                assert!(!f.url.contains("/resolve/main/") && !f.url.contains("/latest/"), "{}", f.url);
            }
        }
    }

    #[test]
    fn archive_paths_cannot_escape() {
        for bad in ["../x", "a/../../x", "/etc/passwd", "C:\\x", "..\\x", "", "a/..\\..\\x", "file.txt:stream"] {
            assert!(safe_path(bad).is_none(), "{bad}");
        }
        assert_eq!(safe_path("./a\\b/c.png").unwrap(), Path::new("a").join("b").join("c.png"));
    }

    #[test]
    fn a_changed_file_is_not_installed() {
        let root = std::env::temp_dir().join(format!("mt-store-{}", std::process::id()));
        let s = Store::new(root.clone()).unwrap();
        let id = "lama-manga";
        std::fs::create_dir_all(s.dir(id)).unwrap();
        std::fs::write(s.dir(id).join(s.entry(id).unwrap().files[0].name()), b"not a model").unwrap();
        assert!(s.verify(id).unwrap_err().to_string().contains("does not match"));
        assert!(!s.is_installed(id));
        assert!(s.model_file(id, "onnx").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bundled_runtimes_are_used_and_kept() {
        let tmp = std::env::temp_dir().join(format!("mt-bundled-{}", std::process::id()));
        let (root, app) = (tmp.join("home"), tmp.join("runtimes"));
        let s = Store::new(root.clone()).unwrap().with_bundled(Some(app.clone()));
        let id = s.runtime("llama-server").unwrap().id.clone();
        assert!(!s.is_installed(&id));
        // A folder whose file list does not match this registry is ignored.
        std::fs::create_dir_all(app.join(&id)).unwrap();
        std::fs::write(app.join(&id).join(MARKER), "other\n").unwrap();
        assert!(!s.is_bundled(&id) && !s.is_installed(&id));
        let e = s.entry(&id).unwrap();
        std::fs::write(app.join(&id).join(MARKER), Store::marker_text(e)).unwrap();
        std::fs::write(app.join(&id).join(".files"), "").unwrap();
        std::fs::create_dir_all(app.join(&id).join("bin")).unwrap();
        std::fs::write(app.join(&id).join("bin").join("llama-server.exe"), b"x").unwrap();
        assert!(s.is_bundled(&id) && s.is_installed(&id));
        assert_eq!(s.runtime_file(&id, "llama-server.exe").unwrap(), app.join(&id).join("bin").join("llama-server.exe"));
        assert!(s.delete(&id).is_err());
        s.verify(&id).unwrap();
        // Models still go to the user's folder.
        assert_eq!(s.dir("lama-manga"), root.join("lama-manga"));
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
