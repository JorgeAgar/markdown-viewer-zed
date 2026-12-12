use anyhow::Context as _;
use blade_graphics as gpu;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use util::ResultExt;

// mdview: remember if we set `VK_LOADER_DRIVERS_DISABLE=*lvp*` so we can
// transparently fall back to lavapipe if hardware Vulkan initialization fails.
#[cfg(target_os = "linux")]
static DISABLED_LVP: AtomicBool = AtomicBool::new(false);

#[cfg_attr(target_os = "macos", derive(Clone))]
pub struct BladeContext {
    pub(super) gpu: Arc<gpu::Context>,
}

impl BladeContext {
    /// mdview: avoid loading Mesa's software Vulkan ICD (lavapipe + libLLVM,
    /// ~18 MiB RSS) when an accessible hardware DRM render node and a
    /// non-software Vulkan ICD manifest are present and the user hasn't
    /// configured Vulkan driver selection. Must be called before spawning
    /// threads that read environment variables.
    #[cfg(target_os = "linux")]
    pub fn prefer_hardware_vulkan() {
        const USER_VARS: &[&str] = &[
            "VK_ICD_FILENAMES",
            "VK_DRIVER_FILES",
            "VK_LOADER_DRIVERS_SELECT",
            "VK_LOADER_DRIVERS_DISABLE",
            "ZED_DEVICE_ID",
        ];
        if USER_VARS.iter().any(|k| std::env::var_os(k).is_some()) {
            return;
        }
        if has_accessible_render_node() && has_hardware_vulkan_icd() {
            // SAFETY: caller ensures single-threaded invocation before worker
            // threads are spawned.
            unsafe {
                std::env::set_var("VK_LOADER_DRIVERS_DISABLE", "*lvp*");
            }
            DISABLED_LVP.store(true, Ordering::Release);
        }
    }

    /// mdview: if hardware Vulkan initialization failed after
    /// `prefer_hardware_vulkan()`, clear our `VK_LOADER_DRIVERS_DISABLE` and
    /// retry so systems without a working hardware Vulkan driver still fall
    /// back to lavapipe.
    #[cfg(target_os = "linux")]
    pub(crate) fn init_or_fallback(first: anyhow::Result<Self>) -> anyhow::Result<Self> {
        if first.is_ok() {
            return first;
        }
        if DISABLED_LVP.swap(false, Ordering::AcqRel) {
            unsafe {
                std::env::remove_var("VK_LOADER_DRIVERS_DISABLE");
            }
            return Self::new();
        }
        first
    }

    #[cfg(not(target_os = "linux"))]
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
fn has_accessible_render_node() -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().starts_with(b"renderD") {
            continue;
        }
        if let Ok(cpath) = CString::new(entry.path().as_os_str().as_bytes())
            && unsafe { libc::access(cpath.as_ptr(), libc::R_OK | libc::W_OK) } == 0
        {
            return true;
        }
    }
    false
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

#[cfg(target_os = "linux")]
fn has_hardware_vulkan_icd() -> bool {
    let mut dirs: Vec<std::path::PathBuf> = vec![
        "/etc/vulkan/icd.d".into(),
        "/usr/share/vulkan/icd.d".into(),
        "/usr/local/share/vulkan/icd.d".into(),
    ];
    if let Some(xdg) = std::env::var_os("XDG_DATA_DIRS") {
        for d in std::env::split_paths(&xdg) {
            dirs.push(d.join("vulkan/icd.d"));
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(is_hardware_vulkan_icd_filename)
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
        use super::is_hardware_vulkan_icd_filename;
        assert!(is_hardware_vulkan_icd_filename("intel_icd.json"));
        assert!(is_hardware_vulkan_icd_filename("radeon_icd.x86_64.json"));
        assert!(is_hardware_vulkan_icd_filename("nvidia_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("lvp_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("lvp_icd.x86_64.json"));
        assert!(!is_hardware_vulkan_icd_filename("vk_swiftshader_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("softpipe.json"));
        assert!(!is_hardware_vulkan_icd_filename("llvmpipe_icd.json"));
        assert!(!is_hardware_vulkan_icd_filename("intel_icd.txt"));
    }
}
