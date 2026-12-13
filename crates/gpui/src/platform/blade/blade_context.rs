use anyhow::Context as _;
use blade_graphics as gpu;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use util::ResultExt;

// mdview: remember if we set `VK_LOADER_DRIVERS_DISABLE=*lvp*` so we can
// transparently fall back to lavapipe if hardware Vulkan initialization fails,
// and let callers join any pre-startup threads before `remove_var` runs.
#[cfg(target_os = "linux")]
static DISABLED_LVP: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static BEFORE_FALLBACK: parking_lot::Mutex<Option<Box<dyn FnOnce() + Send>>> =
    parking_lot::Mutex::new(None);

#[cfg_attr(target_os = "macos", derive(Clone))]
pub struct BladeContext {
    pub(super) gpu: Arc<gpu::Context>,
}

impl BladeContext {
    /// mdview: avoid loading Mesa's software Vulkan ICD (lavapipe + libLLVM,
    /// ~18 MiB RSS) when an accessible hardware DRM render node and a matching
    /// non-software Vulkan ICD manifest are present and the user hasn't
    /// configured Vulkan driver selection. Returns `true` if lavapipe was
    /// disabled. Must be called before spawning threads that read environment
    /// variables.
    #[cfg(target_os = "linux")]
    pub fn prefer_hardware_vulkan() -> bool {
        const USER_VARS: &[&str] = &[
            "VK_ICD_FILENAMES",
            "VK_DRIVER_FILES",
            "VK_ADD_DRIVER_FILES",
            "VK_ADD_ICD_FILENAMES",
            "VK_LOADER_DRIVERS_SELECT",
            "VK_LOADER_DRIVERS_DISABLE",
            "MESA_VK_DEVICE_SELECT",
            "ZED_DEVICE_ID",
        ];
        if USER_VARS.iter().any(|k| std::env::var_os(k).is_some()) {
            return false;
        }
        if has_matching_hardware_gpu_and_icd() {
            // SAFETY: caller ensures single-threaded invocation before worker
            // threads are spawned.
            unsafe {
                std::env::set_var("VK_LOADER_DRIVERS_DISABLE", "*lvp*");
            }
            DISABLED_LVP.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// mdview: register a callback to join any caller-owned startup threads
    /// before `init_or_fallback` calls `remove_var` if hardware Vulkan fails.
    /// Dropped without running when hardware Vulkan succeeds.
    #[cfg(target_os = "linux")]
    pub fn set_before_vulkan_fallback(wait: impl FnOnce() + Send + 'static) {
        *BEFORE_FALLBACK.lock() = Some(Box::new(wait));
    }

    /// mdview: true while we have `VK_LOADER_DRIVERS_DISABLE=*lvp*` set in our
    /// environment, so child processes spawned by GPUI can strip it instead of
    /// inheriting it.
    #[cfg(target_os = "linux")]
    pub(crate) fn disabled_lvp() -> bool {
        DISABLED_LVP.load(Ordering::Acquire)
    }

    /// mdview: if hardware Vulkan initialization failed after
    /// `prefer_hardware_vulkan()`, join any caller startup threads via
    /// `BEFORE_FALLBACK`, clear our `VK_LOADER_DRIVERS_DISABLE`, and retry so
    /// systems without a working hardware Vulkan driver still fall back to
    /// lavapipe without racing any other thread. Called before `LinuxDispatcher`
    /// spawns worker threads.
    #[cfg(target_os = "linux")]
    pub(crate) fn init_or_fallback(first: anyhow::Result<Self>) -> anyhow::Result<Self> {
        let before_fallback = BEFORE_FALLBACK.lock().take();
        if first.is_ok() {
            return first;
        }
        if DISABLED_LVP.swap(false, Ordering::AcqRel) {
            if let Some(wait) = before_fallback {
                wait();
            }
            // SAFETY: `gpu_init` has joined, `LinuxDispatcher` has not spawned
            // its threads yet, and `before_fallback` joined any caller startup
            // threads, so no other threads are reading the environment.
            unsafe {
                std::env::remove_var("VK_LOADER_DRIVERS_DISABLE");
            }
            return Self::new();
        }
        first
    }

    #[cfg(target_os = "freebsd")]
    pub(crate) fn init_or_fallback(first: anyhow::Result<Self>) -> anyhow::Result<Self> {
        first
    }

    pub fn new() -> anyhow::Result<Self> {
        let device_id_forced = match std::env::var("ZED_DEVICE_ID") {
            Ok(val) => parse_pci_id(&val)
                .context("Failed to parse device ID from `ZED_DEVICE_ID` environment variable")
                .log_err(),
            Err(std::env::VarError::NotPresent) => None,
            err => {
                err.context("Failed to read value of `ZED_DEVICE_ID` environment variable")
                    .log_err();
                None
            }
        };
        let gpu = Arc::new(
            unsafe {
                gpu::Context::init(gpu::ContextDesc {
                    presentation: true,
                    validation: false,
                    device_id: device_id_forced.unwrap_or(0),
                    ..Default::default()
                })
            }
            .map_err(|e| anyhow::anyhow!("{e:?}"))?,
        );
        Ok(Self { gpu })
    }
}

#[cfg(target_os = "linux")]
fn accessible_render_node_vendors() -> Vec<Option<String>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut vendors = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().starts_with(b"renderD") {
            continue;
        }
        if let Ok(cpath) = CString::new(entry.path().as_os_str().as_bytes())
            && unsafe { libc::access(cpath.as_ptr(), libc::R_OK | libc::W_OK) } == 0
        {
            let vendor = name.to_str().and_then(|node| {
                std::fs::read_to_string(format!("/sys/class/drm/{node}/device/vendor"))
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
            });
            vendors.push(vendor);
        }
    }
    vendors
}

#[cfg(target_os = "linux")]
fn is_hardware_vulkan_icd_filename(name: &str) -> bool {
    if !name.ends_with(".json") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !(lower.contains("lvp")
        || lower.contains("swiftshader")
        || lower.contains("softpipe")
        || lower.contains("llvmpipe"))
}

/// mdview: match an accessible DRM render node's PCI vendor ID (when present)
/// against Vulkan ICD filenames so VMs (virtio-gpu, qxl, bochs, VMware,
/// VirtualBox) with distro-installed hardware ICDs don't disable lavapipe.
#[cfg(target_os = "linux")]
fn icd_matches_vendor(icd_filename: &str, vendor: Option<&str>) -> bool {
    if !is_hardware_vulkan_icd_filename(icd_filename) {
        return false;
    }
    let lower = icd_filename.to_ascii_lowercase();
    match vendor {
        Some("0x8086") => lower.contains("intel"),
        Some("0x1002") => lower.contains("radeon") || lower.contains("amd"),
        Some("0x10de") => {
            lower.contains("nvidia") || lower.contains("nouveau") || lower.contains("nvk")
        }
        // Non-PCI GPUs (e.g. ARM/Apple SoCs) don't expose a PCI vendor file;
        // match only known non-PCI SoC ICDs so virtual DRM nodes like `vgem` or
        // `vkms` on x86_64 don't match PCI/VM ICDs.
        None => [
            "broadcom",
            "v3dv",
            "panfrost",
            "freedreno",
            "turnip",
            "asahi",
            "honeykrisp",
            "imagination",
            "powervr",
            "lima",
            "etnaviv",
        ]
        .iter()
        .any(|soc| lower.contains(soc)),
        // Unknown or VM PCI vendors (virtio 0x1af4, qxl 0x1b36, bochs 0x1234,
        // vmware 0x15ad, virtualbox 0x80ee, etc.): keep lavapipe enabled.
        Some(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn has_matching_hardware_gpu_and_icd() -> bool {
    let vendors = accessible_render_node_vendors();
    if vendors.is_empty() {
        return false;
    }
    let mut dirs: Vec<std::path::PathBuf> = vec![
        "/etc/vulkan/icd.d".into(),
        "/usr/share/vulkan/icd.d".into(),
        "/usr/local/share/vulkan/icd.d".into(),
    ];
    if let Some(xdg) = std::env::var_os("XDG_DATA_DIRS") {
        for d in std::env::split_paths(&xdg).filter(|p| p.is_absolute()) {
            dirs.push(d.join("vulkan/icd.d"));
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if vendors
                .iter()
                .any(|v| icd_matches_vendor(&name, v.as_deref()))
            {
                return true;
            }
        }
    }
    false
}

fn parse_pci_id(id: &str) -> anyhow::Result<u32> {
    let mut id = id.trim();

    if id.starts_with("0x") || id.starts_with("0X") {
        id = &id[2..];
    }
    let is_hex_string = id.chars().all(|c| c.is_ascii_hexdigit());
    let is_4_chars = id.len() == 4;
    anyhow::ensure!(
        is_4_chars && is_hex_string,
        "Expected a 4 digit PCI ID in hexadecimal format"
    );

    u32::from_str_radix(id, 16).context("parsing PCI ID as hex")
}

#[cfg(test)]
mod tests {
    use super::parse_pci_id;

    #[test]
    fn test_parse_device_id() {
        assert!(parse_pci_id("0xABCD").is_ok());
        assert!(parse_pci_id("ABCD").is_ok());
        assert!(parse_pci_id("abcd").is_ok());
        assert!(parse_pci_id("1234").is_ok());
        assert!(parse_pci_id("123").is_err());
        assert_eq!(
            parse_pci_id(&format!("{:x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:X}", 0x1234)).unwrap(),
        );

        assert_eq!(
            parse_pci_id(&format!("{:#x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:#X}", 0x1234)).unwrap(),
        );
        assert_eq!(
            parse_pci_id(&format!("{:#x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:#X}", 0x1234)).unwrap(),
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_is_hardware_vulkan_icd_filename() {
        use super::{icd_matches_vendor, is_hardware_vulkan_icd_filename};
        assert!(is_hardware_vulkan_icd_filename("intel_icd.json"));
        assert!(is_hardware_vulkan_icd_filename("radeon_icd.x86_64.json"));
        assert!(is_hardware_vulkan_icd_filename("nvidia_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("lvp_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("lvp_icd.x86_64.json"));
        assert!(!is_hardware_vulkan_icd_filename("vk_swiftshader_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("softpipe.json"));
        assert!(!is_hardware_vulkan_icd_filename("llvmpipe_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("intel_icd.txt"));

        assert!(icd_matches_vendor("intel_icd.json", Some("0x8086")));
        assert!(!icd_matches_vendor("radeon_icd.json", Some("0x8086")));
        assert!(icd_matches_vendor("radeon_icd.x86_64.json", Some("0x1002")));
        assert!(icd_matches_vendor("nvidia_icd.json", Some("0x10de")));
        assert!(icd_matches_vendor("nouveau_icd.json", Some("0x10de")));
        // VM GPU with distro-installed Intel ICD must not disable lavapipe.
        assert!(!icd_matches_vendor("intel_icd.json", Some("0x1af4")));
        // Non-PCI ARM/SoC GPU with a SoC ICD matches, while virtual DRM nodes
        // (e.g. vgem/vkms with no PCI vendor) must not match PCI/VM ICDs.
        assert!(icd_matches_vendor("broadcom_icd.json", None));
        assert!(icd_matches_vendor("panfrost_icd.aarch64.json", None));
        assert!(!icd_matches_vendor("intel_icd.x86_64.json", None));
        assert!(!icd_matches_vendor("virtio_icd.x86_64.json", None));
        assert!(!icd_matches_vendor("lvp_icd.json", None));
    }
}
