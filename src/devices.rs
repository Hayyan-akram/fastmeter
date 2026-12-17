//! Connected device & battery scanner using native Win32 Bluetooth, PnP (cfgmgr32), and Power APIs.

use crate::win32::*;
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const DEVPROP_TYPE_MASK: u32 = 0x0FFF;
const DEVPROP_TYPE_SBYTE: u32 = 0x0002;
const DEVPROP_TYPE_BYTE: u32 = 0x0003;
const DEVPROP_TYPE_INT16: u32 = 0x0004;
const DEVPROP_TYPE_UINT16: u32 = 0x0005;
const DEVPROP_TYPE_INT32: u32 = 0x0006;
const DEVPROP_TYPE_UINT32: u32 = 0x0007;
const DEVPROP_TYPE_GUID: u32 = 0x000D;
const DEVPROP_TYPE_BOOLEAN: u32 = 0x0011;
const DEVPROP_TYPE_STRING: u32 = 0x0012;

/// Background device & Bluetooth battery scanner so PnP/CFGMGR32 queries never stall UI ticks.
pub struct DeviceWatcher {
    devices: Arc<Mutex<Vec<ConnectedDevice>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DeviceWatcher {
    pub fn start() -> Self {
        let devices = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let d_arc = Arc::clone(&devices);
        let s_arc = Arc::clone(&stop);

        let thread = std::thread::spawn(move || {
            while !s_arc.load(Ordering::Relaxed) {
                let scanned = scan_connected_devices();
                if let Ok(mut g) = d_arc.lock() {
                    *g = scanned;
                }
                if s_arc.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(2500));
            }
        });

        Self {
            devices,
            stop,
            thread: Some(thread),
        }
    }

    pub fn nudge(&self) {
        if let Some(ref h) = self.thread {
            h.thread().unpark();
        }
    }

    pub fn snapshot(&self) -> Vec<ConnectedDevice> {
        self.devices.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceIcon {
    Pc,
    Headphones,
    Phone,
    Mouse,
    Keyboard,
    Gamepad,
    Bluetooth,
}

#[derive(Clone, Debug)]
pub struct ConnectedDevice {
    pub name: String,
    pub icon: DeviceIcon,
    pub battery: Option<u8>,
    pub charging: bool,
}

const PKEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0x104E_A319,
        data2: 0x6EE2,
        data3: 0x4701,
        data4: [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
    },
    pid: 2,
};

const PKEY_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0x83DA_6326,
        data2: 0x97A6,
        data3: 0x4088,
        data4: [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29],
    },
    pid: 15,
};

const PKEY_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0x8C7E_D206,
        data2: 0x3F8A,
        data3: 0x4827,
        data4: [0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C],
    },
    pid: 2,
};

const PKEY_FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0xA45C_254E,
        data2: 0xDF1C,
        data3: 0x4EFD,
        data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    },
    pid: 14,
};

const PKEY_DEVICE_DESC: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0xA45C_254E,
        data2: 0xDF1C,
        data3: 0x4EFD,
        data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    },
    pid: 2,
};

pub fn scan_connected_devices() -> Vec<ConnectedDevice> {
    let mut devices = Vec::new();

    // 1. This PC internal battery (laptops/tablets)
    let mut power = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut power) } != 0 && (power.BatteryFlag & 128) == 0 {
        let pct = if power.BatteryLifePercent <= 100 {
            Some(power.BatteryLifePercent)
        } else {
            None
        };
        let charging = power.ACLineStatus == 1 || (power.BatteryFlag & 8) != 0;
        devices.push(ConnectedDevice {
            name: "This PC".to_string(),
            icon: DeviceIcon::Pc,
            battery: pct,
            charging,
        });
    }

    // 2. Scan PnP battery & connection properties on BTHENUM, BTHLE, BTHLEDEVICE, HID
    let mut bat_by_mac: HashMap<String, u8> = HashMap::new();
    let mut bat_by_container: HashMap<GUID, u8> = HashMap::new();
    let mut ble_connected_nodes: Vec<(String, Option<String>, Option<GUID>, Option<u8>)> = Vec::new();
    let mut hid_connected_nodes: Vec<(String, Option<u8>)> = Vec::new();

    for enumerator in ["BTHENUM", "BTHLE", "BTHLEDEVICE", "HID"] {
        for dev_id in enum_present_device_ids(enumerator) {
            let mut devinst = 0u32;
            let wide_id = to_wide(&dev_id);
            if unsafe { CM_Locate_DevNodeW(&mut devinst, wide_id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) }
                != 0
            {
                continue;
            }

            let battery = read_devnode_battery(devinst);
            let container = read_devnode_guid(devinst, &PKEY_CONTAINER_ID);
            let mac = extract_bt_mac(&dev_id);

            if let Some(pct) = battery {
                if let Some(ref m) = mac {
                    bat_by_mac.entry(m.clone()).or_insert(pct);
                }
                if let Some(cid) = container {
                    bat_by_container.entry(cid).or_insert(pct);
                }
            }

            let is_conn = read_devnode_bool(devinst, &PKEY_IS_CONNECTED).unwrap_or(false);
            if is_conn && (dev_id.starts_with("BTHLE\\DEV_") || dev_id.starts_with("BTHENUM\\DEV_")) {
                let name = read_devnode_string(devinst, &PKEY_FRIENDLY_NAME)
                    .or_else(|| read_devnode_string(devinst, &PKEY_DEVICE_DESC))
                    .unwrap_or_else(|| "Bluetooth Device".to_string());
                ble_connected_nodes.push((name, mac, container, battery));
            } else if is_conn && enumerator == "HID" && battery.is_some() {
                let name = read_devnode_string(devinst, &PKEY_FRIENDLY_NAME)
                    .or_else(|| read_devnode_string(devinst, &PKEY_DEVICE_DESC))
                    .unwrap_or_else(|| "Wireless Device".to_string());
                hid_connected_nodes.push((name, battery));
            }
        }
    }

    // 3. Connected classic/paired Bluetooth devices via bthprops
    let mut seen_macs: Vec<String> = Vec::new();
    let mut seen_names: Vec<String> = Vec::new();

    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as DWORD,
        fReturnAuthenticated: TRUE,
        fReturnRemembered: TRUE,
        fReturnUnknown: FALSE,
        fReturnConnected: TRUE,
        fIssueInquiry: FALSE,
        cTimeoutMultiplier: 0,
        hRadio: 0,
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as DWORD,
        Address: 0,
        ulClassofDevice: 0,
        fConnected: 0,
        fRemembered: 0,
        fAuthenticated: 0,
        stLastSeen: SYSTEMTIME::default(),
        stLastUsed: SYSTEMTIME::default(),
        szName: [0; 248],
    };

    let h_find = unsafe { BluetoothFindFirstDevice(&params, &mut info) };
    if h_find != 0 && h_find != -1 {
        loop {
            if info.fConnected != 0 {
                let name = utf16_z_to_string(&info.szName);
                let mac = format_bt_mac(info.Address);
                let battery = bat_by_mac.get(&mac).copied();
                let icon = classify_icon(&name, info.ulClassofDevice);
                if !name.is_empty() {
                    seen_macs.push(mac);
                    seen_names.push(name.to_ascii_lowercase());
                    devices.push(ConnectedDevice {
                        name,
                        icon,
                        battery,
                        charging: false,
                    });
                }
            }
            if unsafe { BluetoothFindNextDevice(h_find, &mut info) } == 0 {
                break;
            }
        }
        unsafe { BluetoothFindDeviceClose(h_find) };
    }

    // 4. Add any connected BLE/BTHENUM PnP devices not already added by bthprops
    for (name, mac_opt, cid_opt, direct_bat) in ble_connected_nodes {
        if let Some(ref m) = mac_opt {
            if seen_macs.iter().any(|sm| sm == m) {
                continue;
            }
        }
        if seen_names.iter().any(|sn| sn == &name.to_ascii_lowercase()) {
            continue;
        }
        let battery = direct_bat
            .or_else(|| mac_opt.as_ref().and_then(|m| bat_by_mac.get(m).copied()))
            .or_else(|| cid_opt.as_ref().and_then(|c| bat_by_container.get(c).copied()));
        let icon = classify_icon(&name, 0);
        if let Some(m) = mac_opt {
            seen_macs.push(m);
        }
        seen_names.push(name.to_ascii_lowercase());
        devices.push(ConnectedDevice {
            name,
            icon,
            battery,
            charging: false,
        });
    }

    // 5. Add any wireless HID devices reporting battery
    for (name, battery) in hid_connected_nodes {
        if seen_names.iter().any(|sn| sn == &name.to_ascii_lowercase()) {
            continue;
        }
        let icon = classify_icon(&name, 0);
        seen_names.push(name.to_ascii_lowercase());
        devices.push(ConnectedDevice {
            name,
            icon,
            battery,
            charging: false,
        });
    }

    devices
}

fn enum_present_device_ids(enumerator: &str) -> Vec<String> {
    let filter = to_wide(enumerator);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0u32;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, filter.as_ptr(), flags) } != 0 || len <= 1 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), buf.as_mut_ptr(), len, flags) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for slice in buf.split(|&c| c == 0) {
        if slice.is_empty() {
            break;
        }
        out.push(String::from_utf16_lossy(slice));
    }
    out
}

fn read_devnode_battery(devinst: DWORD) -> Option<u8> {
    let mut prop_type = 0u32;
    let mut buf = [0u8; 8];
    let mut size = buf.len() as u32;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            &PKEY_BT_BATTERY,
            &mut prop_type,
            buf.as_mut_ptr(),
            &mut size,
            0,
        )
    };
    if cr != 0 || size == 0 {
        return None;
    }
    let val = match (prop_type & DEVPROP_TYPE_MASK, size) {
        (DEVPROP_TYPE_BYTE, 1..) | (DEVPROP_TYPE_SBYTE, 1..) => buf[0] as u32,
        (DEVPROP_TYPE_UINT16 | DEVPROP_TYPE_INT16, 2..) => {
            u16::from_le_bytes([buf[0], buf[1]]) as u32
        }
        (DEVPROP_TYPE_UINT32 | DEVPROP_TYPE_INT32, 4..) => {
            u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])
        }
        _ => return None,
    };
    (val <= 100).then_some(val as u8)
}

fn read_devnode_bool(devinst: DWORD, key: &DEVPROPKEY) -> Option<bool> {
    let mut prop_type = 0u32;
    let mut val = 0u8;
    let mut size = 1u32;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(devinst, key, &mut prop_type, &mut val, &mut size, 0)
    };
    if cr == 0 && (prop_type & DEVPROP_TYPE_MASK) == DEVPROP_TYPE_BOOLEAN && size >= 1 {
        Some(val != 0)
    } else {
        None
    }
}

fn read_devnode_guid(devinst: DWORD, key: &DEVPROPKEY) -> Option<GUID> {
    let mut prop_type = 0u32;
    let mut guid = GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };
    let mut size = std::mem::size_of::<GUID>() as u32;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            key,
            &mut prop_type,
            &mut guid as *mut GUID as *mut u8,
            &mut size,
            0,
        )
    };
    if cr == 0
        && (prop_type & DEVPROP_TYPE_MASK) == DEVPROP_TYPE_GUID
        && size == std::mem::size_of::<GUID>() as u32
    {
        Some(guid)
    } else {
        None
    }
}

fn read_devnode_string(devinst: DWORD, key: &DEVPROPKEY) -> Option<String> {
    let mut prop_type = 0u32;
    let mut size = 0u32;
    unsafe {
        CM_Get_DevNode_PropertyW(devinst, key, &mut prop_type, ptr::null_mut(), &mut size, 0);
    }
    if (prop_type & DEVPROP_TYPE_MASK) != DEVPROP_TYPE_STRING || size < 2 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            key,
            &mut prop_type,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
            0,
        )
    };
    if cr != 0 {
        return None;
    }
    let s = utf16_z_to_string(&buf);
    if s.is_empty() { None } else { Some(s) }
}

pub fn format_bt_mac(addr: u64) -> String {
    let bytes = addr.to_le_bytes();
    format!(
        "{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        bytes[5], bytes[4], bytes[3], bytes[2], bytes[1], bytes[0]
    )
}

pub fn extract_bt_mac(instance_id: &str) -> Option<String> {
    for part in instance_id.split(['\\', '&', '_']) {
        if part.len() == 12 && part.bytes().all(|b| b.is_ascii_hexdigit()) {
            let up = part.to_ascii_uppercase();
            if up != "000000000000" {
                return Some(up);
            }
        }
    }
    None
}

pub fn utf16_z_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end]).trim().to_string()
}

pub fn classify_icon(name: &str, cod: u32) -> DeviceIcon {
    let lower = name.to_ascii_lowercase();
    if lower.contains("iphone")
        || lower.contains("android")
        || lower.contains("galaxy")
        || lower.contains("pixel")
        || lower.contains("phone")
    {
        return DeviceIcon::Phone;
    }
    if lower.contains("crusher")
        || lower.contains("headphone")
        || lower.contains("headset")
        || lower.contains("airpod")
        || lower.contains("buds")
        || lower.contains("ear")
        || lower.contains("wh-")
        || lower.contains("wf-")
        || lower.contains("bose")
        || lower.contains("anc")
        || lower.contains("audio")
        || lower.contains("speaker")
    {
        return DeviceIcon::Headphones;
    }
    if lower.contains("mouse") || lower.contains("mx master") || lower.contains("viper") {
        return DeviceIcon::Mouse;
    }
    if lower.contains("keyboard") || lower.contains("keychron") || lower.contains("k380") {
        return DeviceIcon::Keyboard;
    }
    if lower.contains("controller")
        || lower.contains("xbox")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("gamepad")
    {
        return DeviceIcon::Gamepad;
    }

    if cod != 0 {
        let major = (cod >> 8) & 0x1F;
        let minor = (cod >> 2) & 0x3F;
        match major {
            0x02 => return DeviceIcon::Phone,
            0x04 => return DeviceIcon::Headphones,
            0x05 => {
                if (minor & 0x20) != 0 {
                    return DeviceIcon::Mouse;
                }
                if (minor & 0x10) != 0 {
                    return DeviceIcon::Keyboard;
                }
                if minor == 1 || minor == 2 {
                    return DeviceIcon::Gamepad;
                }
            }
            _ => {}
        }
    }

    DeviceIcon::Bluetooth
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_bt_mac() {
        assert_eq!(
            extract_bt_mac("BTHENUM\\DEV_880894EB2150\\9&21878A30&0&BLUETOOTHDEVICE_880894EB2150"),
            Some("880894EB2150".to_string())
        );
        assert_eq!(
            extract_bt_mac("BTHENUM\\{0000111E-0000-1000-8000-00805F9B34FB}_VID&00010094_PID&0004\\9&21878A30&0&880894EB2150_C00000000"),
            Some("880894EB2150".to_string())
        );
        assert_eq!(
            extract_bt_mac("BTHLE\\DEV_470891040A1E\\9&383CD398&0&470891040A1E"),
            Some("470891040A1E".to_string())
        );
    }

    #[test]
    fn test_classify_icon() {
        assert_eq!(classify_icon("Crusher ANC 2", 0), DeviceIcon::Headphones);
        assert_eq!(classify_icon("Fahad's iPhone", 0), DeviceIcon::Phone);
        assert_eq!(classify_icon("MX Master 3S", 0), DeviceIcon::Mouse);
        assert_eq!(classify_icon("Unknown Device", 0x0020_0418), DeviceIcon::Headphones);
    }
}

