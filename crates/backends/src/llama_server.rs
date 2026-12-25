//! Starts, watches and stops the bundled `llama-server`.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};

use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{netgate::NetGate, BackendError, Result};

const READY_TIMEOUT: Duration = Duration::from_secs(120);

/// Servers this process started, with their program, so [`stop_all`] can end
/// them. Windows ends them by itself through a job object; Linux and macOS
/// have nothing like it, and a normal app exit skips the destructors.
static RUNNING: Mutex<Vec<(u32, PathBuf)>> = Mutex::new(Vec::new());

/// Ends every server this process started. The app calls it when it exits.
pub fn stop_all() {
    for (pid, exe) in std::mem::take(&mut *RUNNING.lock().unwrap()) {
        kill_if_running(pid, &exe);
        let _ = std::fs::remove_file(pid_file(&exe, pid));
    }
}

/// Each running server leaves `llama-server-<pid>.pid` beside its program,
/// holding the process id of the app that started it.
fn pid_file(exe: &Path, pid: u32) -> PathBuf {
    exe.with_file_name(format!("llama-server-{pid}.pid"))
}

/// Ends servers left behind by an app that crashed: their owner is gone.
/// A server is ended only if its process still runs this same program,
/// since process ids are reused.
fn reap_orphans(exe: &Path) {
    let Some(dir) = exe.parent() else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("llama-server-").and_then(|n| n.strip_suffix(".pid")) else { continue };
        let (Ok(pid), Ok(owner)) = (pid.parse::<u32>(), std::fs::read_to_string(e.path())) else { continue };
        let owner_alive = owner.trim().parse::<u32>().is_ok_and(|o| process_exe(o).is_some());
        if !owner_alive {
            kill_if_running(pid, exe);
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn process_exe(pid: u32) -> Option<PathBuf> {
    let mut s = sysinfo::System::new().ok()?;
    let p = sysinfo::Pid::from_u32(pid);
    s.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[p]), true);
    Some(s.process(p)?.exe().map(Path::to_path_buf).unwrap_or_default())
}

fn kill_if_running(pid: u32, exe: &Path) {
    let Ok(mut s) = sysinfo::System::new() else { return };
    let p = sysinfo::Pid::from_u32(pid);
    s.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[p]), true);
    let same = |e: &Path| std::fs::canonicalize(e).ok().is_some_and(|e| Some(e) == std::fs::canonicalize(exe).ok());
    if let Some(proc) = s.process(p).filter(|proc| proc.exe().is_some_and(same)) {
        proc.kill();
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub exe: PathBuf,
    pub model: PathBuf,
    pub context: u32,
    pub use_gpu: bool,
    /// Never let the model think before it answers: thinking counts against
    /// the reply limit, so the answer would be cut off.
    pub no_thinking: bool,
    pub log_file: Option<PathBuf>,
}

pub struct LlamaServer {
    child: Child,
    /// Kept apart: the child forgets its id once it has exited.
    pid: Option<u32>,
    port: u16,
    cfg: ServerConfig,
    /// Windows closes this job when we exit, even after a crash, which ends
    /// the server with us.
    #[cfg(windows)]
    _job: Option<win32job::Job>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Gpu {
    pub name: String,
    pub total_mib: u64,
    pub free_mib: u64,
}

fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.kill_on_drop(true).stdin(Stdio::null());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Parses `  Vulkan0: AMD Radeon RX 6900 XT (16368 MiB, 15569 MiB free)`.
fn parse_devices(out: &str) -> Vec<Gpu> {
    out.lines()
        .filter_map(|l| {
            let (_, rest) = l.trim().split_once(": ")?;
            let (name, mem) = rest.rsplit_once(" (")?;
            let (total, free) = mem.strip_suffix(" MiB free)")?.split_once(" MiB, ")?;
            Some(Gpu { name: name.into(), total_mib: total.parse().ok()?, free_mib: free.parse().ok()? })
        })
        .collect()
}

impl Gpu {
    /// Whether this looks like a chip built into the processor. It borrows
    /// main memory, so it can report more free than a real card.
    fn built_in(&self) -> bool {
        let n = self.name.replace("(R)", "").replace("(TM)", "");
        let card = ["NVIDIA", "Radeon RX", "Radeon Pro", "Arc A", "Arc B", "Arc Pro"].iter().any(|c| n.contains(c));
        !card && (n.contains("Radeon") || n.contains("Intel"))
    }
}

/// The card llama.cpp uses: it skips built-in chips when there is a real card.
fn main_gpu(all: Vec<Gpu>) -> Option<Gpu> {
    all.into_iter().max_by_key(|g| (!g.built_in(), g.free_mib))
}

pub async fn list_gpus(exe: &Path) -> Vec<Gpu> {
    let run = command(exe).arg("--list-devices").output();
    match tokio::time::timeout(Duration::from_secs(15), run).await {
        Ok(Ok(o)) => parse_devices(&format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
        _ => vec![],
    }
}

pub fn free_ram_mib() -> u64 {
    let Ok(mut s) = sysinfo::System::new() else { return 0 };
    s.refresh_memory();
    s.available_memory() / (1024 * 1024)
}

/// Compares a model's listed need with what is free. `Err` explains the options.
pub async fn check_memory(exe: &Path, need_gb: f32, use_gpu: bool) -> Result<String> {
    let need = (need_gb * 1024.0) as u64;
    let ram = free_ram_mib();
    let gpu = if use_gpu { main_gpu(list_gpus(exe).await) } else { None };
    if let Some(g) = &gpu {
        if g.free_mib >= need {
            return Ok(format!("{} ({} MiB free)", g.name, g.free_mib));
        }
    }
    // llama.cpp keeps the layers that do not fit on the GPU in main memory.
    let total = ram + gpu.as_ref().map_or(0, |g| g.free_mib);
    if total >= need + 1024 {
        return Ok(match gpu {
            Some(g) => format!("{} with part of the model in RAM (slower)", g.name),
            None => "CPU".into(),
        });
    }
    Err(BackendError::Other(format!(
        "This model needs about {need_gb} GB and only {:.1} GB is free. Choose a smaller model, close other programs, or use a cloud backend.",
        total as f32 / 1024.0
    )))
}

impl LlamaServer {
    pub async fn start(cfg: ServerConfig, gate: &NetGate, cancel: &CancellationToken) -> Result<Self> {
        for (what, p) in [("llama-server", &cfg.exe), ("The translation model", &cfg.model)] {
            if !p.is_file() {
                return Err(BackendError::Other(format!("{what} is not installed ({}).", p.display())));
            }
        }
        let port = {
            let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            l.local_addr()?.port()
        };
        let mut c = command(&cfg.exe);
        c.arg("-m").arg(&cfg.model);
        c.args(["--host", "127.0.0.1", "--port", &port.to_string()]);
        c.args(["-c", &cfg.context.to_string(), "-np", "1", "--jinja", "--no-prefill-assistant"]);
        c.args(["--offline", "--no-ui", "--no-slots", "--cache-ram", "512"]);
        if !cfg.use_gpu {
            c.args(["--device", "none"]);
        }
        if cfg.no_thinking {
            c.args(["--reasoning", "off"]);
        }
        // Inherited settings could bind another address or fetch a model.
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("LLAMA_") || k.to_string_lossy().starts_with("HF_") {
                c.env_remove(k);
            }
        }
        match &cfg.log_file {
            Some(p) => {
                let f = std::fs::File::create(p)?;
                c.stdout(f.try_clone()?).stderr(f);
            }
            None => {
                c.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        reap_orphans(&cfg.exe);
        let child = c.spawn()?;
        if let Some(pid) = child.id() {
            let _ = std::fs::write(pid_file(&cfg.exe, pid), std::process::id().to_string());
            RUNNING.lock().unwrap().push((pid, cfg.exe.clone()));
        }
        #[cfg(windows)]
        let _job = child.raw_handle().and_then(|h| {
            let mut info = win32job::ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            let job = win32job::Job::create_with_limit_info(&info).ok()?;
            job.assign_process(h as isize).ok()?;
            Some(job)
        });
        let pid = child.id();
        let mut s = Self {
            child,
            pid,
            port,
            cfg,
            #[cfg(windows)]
            _job,
        };
        match s.wait_ready(gate, cancel).await {
            Ok(()) => Ok(s),
            Err(e) => {
                s.stop().await;
                Err(e)
            }
        }
    }

    async fn wait_ready(&mut self, gate: &NetGate, cancel: &CancellationToken) -> Result<()> {
        let url = Url::parse(&format!("{}/health", self.base_url())).expect("valid address");
        let start = Instant::now();
        loop {
            if let Some(st) = self.child.try_wait()? {
                return Err(BackendError::Other(format!("llama-server stopped while loading ({st}).{}", self.log_hint())));
            }
            if let Ok(r) = gate.get(&url, Some(Duration::from_secs(2))).await {
                if r.status().is_success() {
                    return Ok(());
                }
            }
            if start.elapsed() > READY_TIMEOUT {
                return Err(BackendError::Other(format!("llama-server was not ready after 120 s.{}", self.log_hint())));
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(BackendError::Cancelled),
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    fn log_hint(&self) -> String {
        self.cfg.log_file.as_ref().map(|p| format!(" See {}.", p.display())).unwrap_or_default()
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn config(&self) -> &ServerConfig {
        &self.cfg
    }

    pub async fn stop(&mut self) {
        let _ = self.child.kill().await;
        self.forget();
    }

    fn forget(&mut self) {
        if let Some(pid) = self.pid.take() {
            RUNNING.lock().unwrap().retain(|(p, _)| *p != pid);
            let _ = std::fs::remove_file(pid_file(&self.cfg.exe, pid));
        }
    }
}

impl Drop for LlamaServer {
    /// The child is killed on drop (`kill_on_drop`); its records go with it.
    fn drop(&mut self) {
        self.forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for llama-server: a copy of a program that waits.
    fn stand_in(dir: &Path) -> (PathBuf, std::process::Command) {
        #[cfg(windows)]
        let (src, args) = (PathBuf::from(r"C:\Windows\System32\PING.EXE"), ["-n", "60", "127.0.0.1"].as_slice());
        #[cfg(not(windows))]
        let (src, args) = (PathBuf::from(if Path::new("/bin/sleep").exists() { "/bin/sleep" } else { "/usr/bin/sleep" }), ["60"].as_slice());
        let exe = dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" });
        std::fs::copy(src, &exe).unwrap();
        let mut c = std::process::Command::new(&exe);
        c.args(args).stdout(Stdio::null()).stderr(Stdio::null());
        (exe, c)
    }

    #[test]
    fn servers_whose_app_is_gone_are_ended_and_others_kept() {
        let d = tempfile::tempdir().unwrap();
        let (exe, mut cmd) = stand_in(d.path());
        let mut orphan = cmd.spawn().unwrap();
        let mut owned = cmd.spawn().unwrap();
        // An owner that has exited: a process that already finished.
        let mut gone = std::process::Command::new(&exe).arg("--bad-option").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let gone_pid = gone.id();
        gone.wait().unwrap();
        std::fs::write(pid_file(&exe, orphan.id()), gone_pid.to_string()).unwrap();
        std::fs::write(pid_file(&exe, owned.id()), std::process::id().to_string()).unwrap();

        reap_orphans(&exe);
        let ended = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            orphan.try_wait().unwrap().is_some()
        });
        let kept = owned.try_wait().unwrap().is_none();
        let _ = owned.kill();
        let _ = orphan.kill();
        assert!(ended && kept, "ended {ended}, kept {kept}");
        assert!(!pid_file(&exe, orphan.id()).exists() && pid_file(&exe, owned.id()).exists());
    }

    #[test]
    fn device_lines_parse() {
        let out = "load_backend: loaded Vulkan\nAvailable devices:\n  Vulkan0: AMD Radeon RX 6900 XT (16368 MiB, 15569 MiB free)\n";
        assert_eq!(
            parse_devices(out),
            vec![Gpu { name: "AMD Radeon RX 6900 XT".into(), total_mib: 16368, free_mib: 15569 }]
        );
    }

    #[test]
    fn a_real_card_is_preferred_to_a_built_in_chip() {
        let out = "Available devices:\n  Vulkan0: NVIDIA GeForce RTX 4060 Laptop GPU (7957 MiB, 7189 MiB free)\n  Vulkan1: AMD Radeon(TM) 890M Graphics (7972 MiB, 7573 MiB free)\n";
        assert_eq!(main_gpu(parse_devices(out)).unwrap().name, "NVIDIA GeForce RTX 4060 Laptop GPU");
        let gpu = |name: &str| Gpu { name: name.into(), total_mib: 1, free_mib: 1 };
        for card in ["AMD Radeon RX 6900 XT", "Intel(R) Arc(TM) A770 Graphics", "Apple M3", "NVIDIA GeForce GTX 1060"] {
            assert!(!gpu(card).built_in(), "{card}");
        }
        for chip in ["AMD Radeon(TM) Graphics", "AMD Radeon 780M Graphics", "Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) 140V GPU (16GB)"] {
            assert!(gpu(chip).built_in(), "{chip}");
        }
        assert_eq!(main_gpu(vec![gpu("Intel(R) UHD Graphics 770")]).unwrap().name, "Intel(R) UHD Graphics 770");
    }
}
