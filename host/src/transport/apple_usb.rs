//! Why USB cannot work yet: an iPad on the cable, and whether Apple Devices
//! is installed. Windows only reaches an iPad through Apple's device service,
//! and the Microsoft Store Apple Devices app runs that service only while the
//! app is open. The USB supervisor asks only when the service is unreachable.

/// The Microsoft Store package that provides Apple's device service.
pub const APPLE_DEVICES_FAMILY: &str = "AppleInc.AppleDevices_nzyj5cx40ttqa";
pub const APPLE_DEVICES_STORE_URL: &str = "https://apps.microsoft.com/detail/9np83lwlpz9k";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppleUsbState {
    /// iPhones and iPads attached by cable, whether or not Apple's service runs.
    pub cabled_devices: usize,
    /// Those of them that are certainly iPads.
    pub ipads: usize,
    /// The Microsoft Store Apple Devices app is installed for this user.
    pub apple_devices_installed: bool,
}

/// The USB product ID of every iPad that runs the app. iPhones have others.
pub const IPAD_PRODUCT: u16 = 0x12AB;

/// The product ID in a present USB instance ID that names an iPhone or iPad
/// itself, e.g. `USB\VID_05AC&PID_12AB\00008112000123456789001E`. Its
/// interface children (`&MI_00`, `&MI_01`) and Apple keyboards, mice and
/// adapters do not count.
pub fn apple_mobile_product(instance_id: &str) -> Option<u16> {
    let mut parts = instance_id.split('\\');
    if !parts.next()?.eq_ignore_ascii_case("USB") {
        return None;
    }
    let hardware = parts.next()?.to_ascii_uppercase();
    if hardware.contains("&MI_") {
        return None;
    }
    let product = hardware.strip_prefix("VID_05AC&PID_")?.get(..4)?;
    let product = u16::from_str_radix(product, 16).ok()?;
    // Apple assigns 0x12xx product IDs to iPhone, iPad and iPod touch.
    (product >> 8 == 0x12).then_some(product)
}

pub fn probe() -> AppleUsbState {
    #[cfg(windows)]
    {
        let products: Vec<u16> = windows_impl::present_usb_ids()
            .iter()
            .filter_map(|id| apple_mobile_product(id))
            .collect();
        AppleUsbState {
            cabled_devices: products.len(),
            ipads: products.iter().filter(|&&id| id == IPAD_PRODUCT).count(),
            apple_devices_installed: windows_impl::apple_devices_installed(),
        }
    }
    #[cfg(not(windows))]
    {
        AppleUsbState::default()
    }
}

/// Opens the Apple Devices app, which starts Apple's device service.
pub fn open_apple_devices() -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(format!(r"shell:AppsFolder\{APPLE_DEVICES_FAMILY}!App"))
            .spawn()
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
mod windows_impl {
    use windows::core::w;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_GETIDLIST_FILTER_ENUMERATOR,
        CM_GETIDLIST_FILTER_PRESENT, CR_SUCCESS,
    };

    /// Instance IDs of every present device on the USB bus.
    pub fn present_usb_ids() -> Vec<String> {
        let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
        // The list can grow between the size query and the read; retry once.
        for _ in 0..2 {
            let mut len = 0u32;
            if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, w!("USB"), flags) } != CR_SUCCESS {
                return Vec::new();
            }
            let mut buffer = vec![0u16; len as usize];
            if unsafe { CM_Get_Device_ID_ListW(w!("USB"), &mut buffer, flags) } == CR_SUCCESS {
                return buffer
                    .split(|&unit| unit == 0)
                    .filter(|id| !id.is_empty())
                    .map(String::from_utf16_lossy)
                    .collect();
            }
        }
        Vec::new()
    }

    /// Windows creates a package's data folder when it is installed for the
    /// user and removes it on uninstall.
    pub fn apple_devices_installed() -> bool {
        std::env::var_os("LOCALAPPDATA").is_some_and(|local| {
            std::path::Path::new(&local)
                .join("Packages")
                .join(super::APPLE_DEVICES_FAMILY)
                .is_dir()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{apple_mobile_product, IPAD_PRODUCT};

    #[test]
    fn counts_only_the_attached_iphone_or_ipad_itself() {
        // As Windows names an iPad Pro on the cable, with a made-up serial number.
        let ipad = r"USB\VID_05AC&PID_12AB\00008112000123456789001E";
        assert_eq!(apple_mobile_product(ipad), Some(IPAD_PRODUCT));
        let phone = apple_mobile_product(r"usb\vid_05ac&pid_12a8\serial");
        assert!(phone.is_some_and(|product| product != IPAD_PRODUCT));
        for other in [
            r"USB\VID_05AC&PID_12AB&MI_00\9&41CBFE6&0&0000",
            r"USB\VID_05AC&PID_12AB&MI_01\9&41CBFE6&0&0001",
            // An Apple keyboard, another vendor's device and non-USB buses.
            r"USB\VID_05AC&PID_0267\5&1234",
            r"USB\VID_046D&PID_12AB\serial",
            r"HID\VID_05AC&PID_12AB\serial",
            r"USB\VID_05AC&PID_12",
            "USB",
        ] {
            assert_eq!(apple_mobile_product(other), None, "{other}");
        }
    }
}
