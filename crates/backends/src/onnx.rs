//! In-process inference through ONNX Runtime.

use std::{path::{Path, PathBuf}, sync::{Mutex, OnceLock}};

use ort::{environment::Environment, session::{Session, SessionInputValue}, value::Tensor as OrtTensor};
use serde::{Deserialize, Serialize};

use crate::{BackendError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    #[default]
    Auto,
    Cuda,
    DirectMl,
    CoreMl,
    Cpu,
}

#[derive(Debug, Clone)]
pub enum Tensor {
    F32(Vec<usize>, Vec<f32>),
    I64(Vec<usize>, Vec<i64>),
}

impl Tensor {
    pub fn f32(self) -> Result<(Vec<usize>, Vec<f32>)> {
        match self {
            Self::F32(s, d) => Ok((s, d)),
            Self::I64(..) => Err(BackendError::Other("model returned integers where floats were expected".into())),
        }
    }
    pub fn i64(self) -> Result<(Vec<usize>, Vec<i64>)> {
        match self {
            Self::I64(s, d) => Ok((s, d)),
            Self::F32(..) => Err(BackendError::Other("model returned floats where integers were expected".into())),
        }
    }
}

/// A vision model that can be loaded, run and unloaded by the runner.
pub trait VisionModel: Send + Sync {
    fn load(&mut self, device: Device) -> Result<()>;
    fn unload(&mut self);
    fn infer(&self, inputs: Vec<(&str, Tensor)>) -> Result<Vec<Tensor>>;
}

struct Loaded {
    session: Session,
    device: Device,
}

pub struct OnnxModel {
    path: PathBuf,
    loaded: Mutex<Option<Loaded>>,
}

fn environment() -> Result<&'static Environment> {
    static ENV: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        // ONNX Runtime reports usage events on Windows unless told not to.
        ort::init().with_name("manga-translator").with_telemetry(false).build().map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| BackendError::Other(format!("ONNX Runtime did not start: {e}")))
}

/// The providers to try for `device`, best first. CPU always works.
fn candidates(device: Device) -> Vec<Device> {
    match device {
        Device::Auto => {
            let mut v = Vec::new();
            if cfg!(feature = "cuda") {
                v.push(Device::Cuda);
            }
            if cfg!(windows) {
                v.push(Device::DirectMl);
            }
            if cfg!(target_os = "macos") {
                v.push(Device::CoreMl);
            }
            v.push(Device::Cpu);
            v
        }
        d => vec![d],
    }
}

fn open(path: &Path, device: Device) -> Result<Session> {
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(1, 16));
    let e = |x: String| BackendError::Other(format!("{}: {x}", path.display()));
    let mut b = Session::builder(environment()?)?.with_intra_threads(threads).map_err(|x| e(x.to_string()))?;
    let unsupported = |n: &str| Err(BackendError::Other(format!("This build has no {n} support.")));
    match device {
        Device::Cpu | Device::Auto => {}
        Device::DirectMl => {
            #[cfg(windows)]
            {
                // DirectML requires sequential execution without memory patterns.
                b = b
                    .with_memory_pattern(false)
                    .and_then(|b| b.with_parallel_execution(false))
                    .and_then(|b| {
                        b.with_execution_providers([ort::ep::DirectML::default()
                            .with_performance_preference(ort::ep::directml::PerformancePreference::HighPerformance)
                            .build()
                            .error_on_failure()])
                    })
                    .map_err(|x| e(x.to_string()))?;
            }
            #[cfg(not(windows))]
            return unsupported("DirectML");
        }
        Device::Cuda => {
            #[cfg(feature = "cuda")]
            {
                b = b
                    .with_execution_providers([ort::ep::CUDA::default().build().error_on_failure()])
                    .map_err(|x| e(x.to_string()))?;
            }
            #[cfg(not(feature = "cuda"))]
            return unsupported("CUDA");
        }
        Device::CoreMl => {
            #[cfg(target_os = "macos")]
            {
                b = b
                    .with_execution_providers([ort::ep::CoreML::default().build().error_on_failure()])
                    .map_err(|x| e(x.to_string()))?;
            }
            #[cfg(not(target_os = "macos"))]
            return unsupported("CoreML");
        }
    }
    b.commit_from_file(path).map_err(|x| e(x.to_string()))
}

impl OnnxModel {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), loaded: Mutex::new(None) }
    }

    pub fn open(path: impl Into<PathBuf>, device: Device) -> Result<Self> {
        let mut m = Self::new(path);
        m.load(device)?;
        Ok(m)
    }

    /// Where the model ended up, after any fallback.
    pub fn device(&self) -> Option<Device> {
        self.loaded.lock().unwrap().as_ref().map(|l| l.device)
    }

    fn run(session: &mut Session, inputs: &[(&str, Tensor)]) -> Result<Vec<Tensor>> {
        let mut vals: Vec<(String, SessionInputValue)> = Vec::with_capacity(inputs.len());
        for (name, t) in inputs {
            let v: SessionInputValue = match t {
                Tensor::F32(s, d) => OrtTensor::from_array((s.clone(), d.clone()))?.into(),
                Tensor::I64(s, d) => OrtTensor::from_array((s.clone(), d.clone()))?.into(),
            };
            vals.push((name.to_string(), v));
        }
        let names: Vec<String> = session.outputs().iter().map(|o| o.name().to_string()).collect();
        let out = session.run(vals)?;
        names
            .iter()
            .map(|n| {
                let v = out.get(n).ok_or_else(|| BackendError::Other(format!("missing output {n}")))?;
                if let Ok((s, d)) = v.try_extract_tensor::<f32>() {
                    return Ok(Tensor::F32(s.iter().map(|x| *x as usize).collect(), d.to_vec()));
                }
                let (s, d) = v.try_extract_tensor::<i64>()?;
                Ok(Tensor::I64(s.iter().map(|x| *x as usize).collect(), d.to_vec()))
            })
            .collect()
    }
}

impl VisionModel for OnnxModel {
    fn load(&mut self, device: Device) -> Result<()> {
        if !self.path.is_file() {
            return Err(BackendError::Other(format!("Model file not found: {}", self.path.display())));
        }
        let mut last = None;
        for d in candidates(device) {
            match open(&self.path, d) {
                Ok(session) => {
                    tracing::info!(model = %self.path.display(), device = ?d, "loaded");
                    *self.loaded.lock().unwrap() = Some(Loaded { session, device: d });
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!(device = ?d, "could not load: {e}");
                    last = Some(e);
                }
            }
        }
        Err(last.expect("at least one candidate"))
    }

    fn unload(&mut self) {
        *self.loaded.lock().unwrap() = None;
    }

    fn infer(&self, inputs: Vec<(&str, Tensor)>) -> Result<Vec<Tensor>> {
        let mut g = self.loaded.lock().unwrap();
        let l = g.as_mut().ok_or_else(|| BackendError::Other("model is not loaded".into()))?;
        match Self::run(&mut l.session, &inputs) {
            Err(e) if l.device != Device::Cpu => {
                // Some graphs load on a GPU provider but fail when run.
                tracing::warn!(device = ?l.device, "inference failed, retrying on CPU: {e}");
                *l = Loaded { session: open(&self.path, Device::Cpu)?, device: Device::Cpu };
                Self::run(&mut l.session, &inputs)
            }
            r => r,
        }
    }
}
