//! Starts, watches and stops the bundled `llama-server`.

use std::{path::{Path, PathBuf}, process::Stdio, time::{Duration, Instant}};

use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{netgate::NetGate, BackendError, Result};

const READY_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub exe: PathBuf,
    pub model: PathBuf,
    pub context: u32,
    pub use_gpu: bool,
    pub log_file: Option<PathBuf>,
}

pub struct LlamaServer {
    child: Child,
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
    let gpu = if use_gpu { list_gpus(exe).await.into_iter().max_by_key(|g| g.free_mib) } else { None };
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
        let child = c.spawn()?;
        #[cfg(windows)]
        let _job = child.raw_handle().and_then(|h| {
            let mut info = win32job::ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            let job = win32job::Job::create_with_limit_info(&info).ok()?;
            job.assign_process(h as isize).ok()?;
            Some(job)
        });
        let mut s = Self {
            child,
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lines_parse() {
        let out = "load_backend: loaded Vulkan\nAvailable devices:\n  Vulkan0: AMD Radeon RX 6900 XT (16368 MiB, 15569 MiB free)\n";
        assert_eq!(
            parse_devices(out),
            vec![Gpu { name: "AMD Radeon RX 6900 XT".into(), total_mib: 16368, free_mib: 15569 }]
        );
    }
}
