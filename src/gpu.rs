//! GPU backend selection and host graphics probing.
//!
//! This module owns the `--gpu` vocabulary and the decision of which emulator
//! renderer to ask for. It does not render anything itself: the SDK emulator
//! owns the host GL/Vulkan context. `gpu-bench` reports what the host exposes
//! (DRM render nodes, Vulkan ICD manifests, EGL vendor manifests and tools) so
//! an agent can tell hardware from software before a slow boot.

use std::path::{Path, PathBuf};

use crate::util;

pub const DEFAULT_GPU: &str = "swiftshader_indirect";
pub const GPU_AUTO: &str = "auto";
pub const CUSTOM_PREFIX: &str = "custom-icd:";

/// Renderers the emulator accepts via `-gpu`.
pub const GPU_MODES: &[&str] = &[
    "swiftshader_indirect",
    "angle_indirect",
    "host",
    "guest",
    "off",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuBackend {
    Host,
    AngleIndirect,
    SwiftShaderIndirect,
    Guest,
    Off,
    /// A Vulkan ICD manifest supplied by the operator. The emulator runs
    /// `-gpu host` and inherits `VK_ICD_FILENAMES`; this is the hook for a
    /// future Rust software Vulkan/EGL implementation.
    CustomIcd { path: PathBuf },
}

impl GpuBackend {
    pub fn name(&self) -> &'static str {
        match self {
            GpuBackend::Host => "host",
            GpuBackend::AngleIndirect => "angle_indirect",
            GpuBackend::SwiftShaderIndirect => "swiftshader_indirect",
            GpuBackend::Guest => "guest",
            GpuBackend::Off => "off",
            GpuBackend::CustomIcd { .. } => "custom_icd",
        }
    }

    /// Value passed to the emulator's `-gpu` flag.
    pub fn emulator_gpu(&self) -> &'static str {
        match self {
            GpuBackend::Host | GpuBackend::CustomIcd { .. } => "host",
            GpuBackend::AngleIndirect => "angle_indirect",
            GpuBackend::SwiftShaderIndirect => "swiftshader_indirect",
            GpuBackend::Guest => "guest",
            GpuBackend::Off => "off",
        }
    }

    /// Explicit environment for the emulator child process. Parent variables
    /// are inherited too, so an operator can add EGL settings themselves.
    pub fn env(&self) -> Vec<(String, String)> {
        match self {
            GpuBackend::CustomIcd { path } => {
                let mut env = vec![(
                    "VK_ICD_FILENAMES".to_string(),
                    path.display().to_string(),
                )];
                if let Ok(dirs) = std::env::var("EGL_VENDOR_LIBRARY_DIRS") {
                    if !dirs.trim().is_empty() {
                        env.push(("EGL_VENDOR_LIBRARY_DIRS".to_string(), dirs));
                    }
                }
                env
            }
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GpuPlan {
    pub backend: GpuBackend,
    /// Concrete `-gpu` value (`custom-icd:` becomes `host`).
    pub emulator: String,
    pub reason: String,
    pub env: Vec<(String, String)>,
}

impl GpuPlan {
    fn new(backend: GpuBackend, reason: impl Into<String>) -> Self {
        Self {
            emulator: backend.emulator_gpu().to_string(),
            env: backend.env(),
            reason: reason.into(),
            backend,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GpuProbe {
    pub dri_dir: PathBuf,
    pub dri_exists: bool,
    pub render_nodes: Vec<PathBuf>,
    pub usable_render_node: Option<PathBuf>,
    pub vulkan_icd_env: Option<String>,
    pub vulkan_driver_files_env: Option<String>,
    pub egl_vendor_env: Option<String>,
    pub vulkan_icd_files: Vec<PathBuf>,
    pub egl_vendor_files: Vec<PathBuf>,
    pub vulkaninfo: bool,
    pub eglinfo: bool,
    pub glxinfo: bool,
}

/// `--gpu` values for help text and errors.
pub fn choices() -> Vec<String> {
    let mut out = vec![GPU_AUTO.to_string()];
    out.extend(GPU_MODES.iter().map(|m| (*m).to_string()));
    out.push(format!("{CUSTOM_PREFIX}<icd.json>"));
    out
}

pub fn valid(spec: &str) -> bool {
    spec == GPU_AUTO
        || GPU_MODES.contains(&spec)
        || spec.strip_prefix(CUSTOM_PREFIX).is_some_and(|p| !p.trim().is_empty())
}

pub fn render_node_usable(path: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

fn read_dir_json(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn probe() -> GpuProbe {
    let dri_dir = PathBuf::from("/dev/dri");
    let mut render_nodes: Vec<PathBuf> = std::fs::read_dir(&dri_dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("renderD"))
                })
                .collect()
        })
        .unwrap_or_default();
    render_nodes.sort();
    let usable_render_node = render_nodes.iter().find(|p| render_node_usable(p)).cloned();

    let mut vulkan_icd_files = Vec::new();
    let mut egl_vendor_files = Vec::new();
    for dir in [
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
    ] {
        vulkan_icd_files.extend(read_dir_json(Path::new(dir)));
    }
    for dir in ["/usr/share/glvnd/egl_vendor.d", "/etc/glvnd/egl_vendor.d"] {
        egl_vendor_files.extend(read_dir_json(Path::new(dir)));
    }

    GpuProbe {
        dri_exists: dri_dir.is_dir(),
        render_nodes,
        usable_render_node,
        vulkan_icd_env: env_nonempty("VK_ICD_FILENAMES"),
        vulkan_driver_files_env: env_nonempty("VK_DRIVER_FILES"),
        egl_vendor_env: env_nonempty("EGL_VENDOR_LIBRARY_DIRS"),
        vulkan_icd_files,
        egl_vendor_files,
        vulkaninfo: util::which("vulkaninfo").is_some(),
        eglinfo: util::which("eglinfo").is_some(),
        glxinfo: util::which("glxinfo").is_some(),
        dri_dir,
    }
}

fn auto_plan(usable_render_node: bool) -> GpuPlan {
    if usable_render_node {
        GpuPlan::new(
            GpuBackend::Host,
            "auto: a /dev/dri/renderD* node is readable/writable, so the emulator can use the host GPU",
        )
    } else {
        GpuPlan::new(
            GpuBackend::SwiftShaderIndirect,
            "auto: no usable /dev/dri/renderD* node, so the emulator uses SwiftShader (software)",
        )
    }
}

pub fn resolve(requested: &str) -> Result<GpuPlan, String> {
    if !valid(requested) {
        return Err(format!(
            "unknown --gpu {requested:?}; choose one of {}",
            choices().join(", ")
        ));
    }
    if requested == GPU_AUTO {
        let probe = probe();
        return Ok(auto_plan(probe.usable_render_node.is_some()));
    }
    if let Some(raw) = requested.strip_prefix(CUSTOM_PREFIX) {
        let path = PathBuf::from(raw.trim());
        if raw.trim().is_empty() {
            return Err(format!(
                "unknown --gpu {requested:?}; {CUSTOM_PREFIX} needs a manifest path"
            ));
        }
        if !path.is_file() {
            return Err(format!(
                "custom Vulkan ICD {} does not exist or is not a file",
                path.display()
            ));
        }
        let path = path.canonicalize().unwrap_or(path);
        return Ok(GpuPlan::new(
            GpuBackend::CustomIcd { path: path.clone() },
            format!(
                "custom Vulkan ICD {} with the emulator's host renderer; the emulator must load Vulkan ICDs for this to take effect",
                path.display()
            ),
        ));
    }
    let backend = match requested {
        "host" => GpuBackend::Host,
        "angle_indirect" => GpuBackend::AngleIndirect,
        "swiftshader_indirect" => GpuBackend::SwiftShaderIndirect,
        "guest" => GpuBackend::Guest,
        "off" => GpuBackend::Off,
        other => unreachable!("validated above: {other}"),
    };
    Ok(GpuPlan::new(backend, "explicit"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_choices_stay_in_sync() {
        assert!(GPU_MODES.contains(&DEFAULT_GPU));
        assert!(valid(GPU_AUTO));
        assert!(valid("swiftshader_indirect"));
        assert!(valid("custom-icd:/tmp/x.json"));
        assert!(!valid("custom-icd:"));
        assert!(!valid("bogus"));
        let all = choices();
        assert!(all.contains(&GPU_AUTO.to_string()));
        assert!(all.iter().any(|c| c.starts_with(CUSTOM_PREFIX)));
    }

    #[test]
    fn auto_uses_host_only_with_a_usable_render_node() {
        let host = auto_plan(true);
        assert_eq!(host.backend, GpuBackend::Host);
        assert!(host.reason.contains("renderD"));
        let soft = auto_plan(false);
        assert_eq!(soft.backend, GpuBackend::SwiftShaderIndirect);
        assert!(soft.reason.contains("software"));
    }

    #[test]
    fn custom_icd_maps_to_host_and_exports_the_manifest() {
        let dir = std::env::temp_dir().join(format!("statica-gpu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let icd = dir.join("software_icd.json");
        std::fs::write(&icd, "{}").unwrap();
        let plan = resolve(&format!("{CUSTOM_PREFIX}{}", icd.display())).unwrap();
        assert_eq!(plan.emulator, "host");
        assert_eq!(plan.backend.name(), "custom_icd");
        assert!(plan
            .env
            .iter()
            .any(|(k, v)| k == "VK_ICD_FILENAMES" && v.contains("software_icd.json")));
        assert!(resolve(&format!("{CUSTOM_PREFIX}/no/such/icd.json")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_backends_keep_their_emulator_value() {
        for (spec, emu, name) in [
            ("host", "host", "host"),
            ("angle_indirect", "angle_indirect", "angle_indirect"),
            (
                "swiftshader_indirect",
                "swiftshader_indirect",
                "swiftshader_indirect",
            ),
            ("guest", "guest", "guest"),
            ("off", "off", "off"),
        ] {
            let plan = resolve(spec).unwrap();
            assert_eq!(plan.emulator, emu);
            assert_eq!(plan.backend.name(), name);
            assert_eq!(plan.reason, "explicit");
        }
        assert!(resolve("nope").is_err());
    }
}
