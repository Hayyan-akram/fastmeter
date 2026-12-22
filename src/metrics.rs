//! Native Win32 telemetry engine with minimal overhead and zero external dependencies.

use crate::devices::{scan_connected_devices, utf16_z_to_string, ConnectedDevice};
use crate::media::MediaState;
use crate::skin::{
    BatteryField, DiskField, MeasureDef, MeasureKind, NetUnit, RamField,
};
use crate::win32::{
    qpc_freq, qpc_now, to_wide, FreeMibTable, GetBestInterface, GetCurrentProcess,
    GetDiskFreeSpaceExW, GetIfTable2, GetLocalTime, GetSystemPowerStatus, GetSystemTimes,
    GetTickCount64, GlobalMemoryStatusEx, K32GetProcessMemoryInfo, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, FILETIME, GUID,
    MEMORYSTATUSEX, MIB_IF_ROW2, MIB_IF_TABLE2, PROCESS_MEMORY_COUNTERS, SYSTEMTIME,
    SYSTEM_POWER_STATUS, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
    WLAN_INTF_OPCODE_CURRENT_CONNECTION,
};
use std::collections::{HashMap, VecDeque};
use std::ptr;

#[derive(Clone, Debug)]
pub struct MeasureSample {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub text: String,
    pub history: VecDeque<f64>,
}

impl Default for MeasureSample {
    fn default() -> Self {
        Self {
            value: 0.0,
            min: 0.0,
            max: 100.0,
            text: String::new(),
            history: VecDeque::new(),
        }
    }
}

pub struct SystemSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    pub cpu_pct: f64,

    prev_net_in: u64,
    prev_net_out: u64,
    prev_net_qpc: i64,
    prev_net_sig: u64,
    qpc_freq_val: i64,
    net_in_bps: f64,
    net_out_bps: f64,
    net_initialized: bool,
    pub net_type: String,
    pub net_name: String,
    wlan_cache_guid: GUID,
    wlan_cache_ssid: Option<String>,
    wlan_cache_qpc: i64,

    pub devices: Vec<ConnectedDevice>,
    pub media: MediaState,

    pub boot_ms: f64,
}

impl SystemSampler {
    pub fn new(boot_ms: f64) -> Self {
        let mut s = Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            cpu_pct: 0.0,
            prev_net_in: 0,
            prev_net_out: 0,
            prev_net_qpc: 0,
            prev_net_sig: 0,
            qpc_freq_val: qpc_freq().max(1),
            net_in_bps: 0.0,
            net_out_bps: 0.0,
            net_initialized: false,
            net_type: String::from("Checking"),
            net_name: String::from("..."),
            wlan_cache_guid: GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            },
            wlan_cache_ssid: None,
            wlan_cache_qpc: 0,
            devices: Vec::new(),
            media: MediaState::default(),
            boot_ms,
        };
        s.sample_cpu();
        s
    }

    pub fn tick_shared(&mut self, need_cpu: bool, need_net: bool) {
        if need_cpu {
            self.sample_cpu();
        }
        if need_net {
            self.sample_network();
        }
    }

    pub fn ensure_net_baseline(&mut self) {
        if !self.net_initialized {
            self.sample_network();
        }
    }

    /// Synchronous scan used only by the CLI `--probe` diagnostic.
    pub fn refresh_devices_sync(&mut self) {
        self.devices = scan_connected_devices();
    }

    fn sample_cpu(&mut self) {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return;
        }
        let i = idle.as_u64();
        let k = kernel.as_u64();
        let u = user.as_u64();

        if self.prev_kernel != 0 || self.prev_user != 0 {
            let d_idle = i.saturating_sub(self.prev_idle);
            let d_kernel = k.saturating_sub(self.prev_kernel);
            let d_user = u.saturating_sub(self.prev_user);
            let total = d_kernel + d_user;
            if total > 0 {
                let active = total.saturating_sub(d_idle);
                self.cpu_pct = ((active as f64) * 100.0 / (total as f64)).clamp(0.0, 100.0);
            }
        }
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;
    }

    fn sample_network(&mut self) {
        let mut table: *mut MIB_IF_TABLE2 = ptr::null_mut();
        let err = unsafe { GetIfTable2(&mut table) };
        if err != 0 || table.is_null() {
            return;
        }

        let mut total_in: u64 = 0;
        let mut total_out: u64 = 0;
        let mut active_sig: u64 = 0;
        let mut best_if_idx = 0u32;
        let has_best = unsafe { GetBestInterface(0x0808_0808, &mut best_if_idx) } == 0;
        let mut primary_match: Option<(String, String)> = None;
        let mut fallback_match: Option<(u8, String, String)> = None;

        unsafe {
            let count = (*table).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
            for row in rows {
                // Skip loopback (24), tunnel (131), non-operational, and NDIS filter interfaces (bit 1).
                if row.Type == 24 || row.Type == 131 || row.OperStatus != 1 {
                    continue;
                }
                if (row.InterfaceAndOperStatusFlags & 0x02) != 0 {
                    continue;
                }
                // Only count hardware/physical interfaces to avoid double counting virtual filters.
                if (row.InterfaceAndOperStatusFlags & 0x01) == 0 {
                    continue;
                }

                if row.MediaConnectState == 1 {
                    total_in = total_in.saturating_add(row.InOctets);
                    total_out = total_out.saturating_add(row.OutOctets);
                    active_sig = active_sig.wrapping_mul(31).wrapping_add(row.InterfaceIndex as u64 + 1);

                    let mut ssid_opt: Option<&str> = None;
                    if row.Type == 71 {
                        let now_qpc = qpc_now();
                        let stale = self.wlan_cache_guid != row.InterfaceGuid
                            || self.wlan_cache_qpc == 0
                            || ((now_qpc - self.wlan_cache_qpc) as f64 / self.qpc_freq_val as f64)
                                >= 3.0;
                        if stale {
                            self.wlan_cache_ssid = query_wifi_ssid(&row.InterfaceGuid);
                            self.wlan_cache_guid = row.InterfaceGuid;
                            self.wlan_cache_qpc = now_qpc;
                        }
                        ssid_opt = self.wlan_cache_ssid.as_deref();
                    }
                    let (kind, name, rank) = classify_net_row(row, ssid_opt);
                    if has_best && row.InterfaceIndex == best_if_idx {
                        primary_match = Some((kind, name));
                    } else if fallback_match
                        .as_ref()
                        .is_none_or(|(best_r, ..)| rank > *best_r)
                    {
                        fallback_match = Some((rank, kind, name));
                    }
                }
            }
            FreeMibTable(table as *mut _);
        }

        if let Some((k, n)) = primary_match {
            self.net_type = k;
            self.net_name = n;
        } else if let Some((_, k, n)) = fallback_match {
            self.net_type = k;
            self.net_name = n;
        } else {
            self.net_type = String::from("Offline");
            self.net_name = String::from("Disconnected");
        }

        let now_qpc = qpc_now();
        if !self.net_initialized || self.prev_net_sig != active_sig || now_qpc <= self.prev_net_qpc {
            self.net_in_bps = 0.0;
            self.net_out_bps = 0.0;
            self.prev_net_in = total_in;
            self.prev_net_out = total_out;
            self.prev_net_qpc = now_qpc;
            self.prev_net_sig = active_sig;
            self.net_initialized = true;
            return;
        }

        // Integrate across full >= 0.85s windows so high-frequency widget ticks (e.g. 33ms audio)
        // never chop NDIS counter updates into noisy/zeroed 200ms slices.
        let dt = (now_qpc - self.prev_net_qpc) as f64 / (self.qpc_freq_val as f64);
        if dt >= 0.85 {
            let d_in = total_in.saturating_sub(self.prev_net_in);
            let d_out = total_out.saturating_sub(self.prev_net_out);
            self.net_in_bps = (d_in as f64) / dt;
            self.net_out_bps = (d_out as f64) / dt;
            self.prev_net_in = total_in;
            self.prev_net_out = total_out;
            self.prev_net_qpc = now_qpc;
        }
    }
}

pub struct SnapshotContext {
    pub ram_pct: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_free_gb: f64,
    pub local_time: SYSTEMTIME,
    pub uptime_secs: u64,
    battery: Option<(f64, bool)>,
    app_mem_mb: Option<f64>,
}

impl SnapshotContext {
    pub fn capture() -> Self {
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        };
        unsafe { GlobalMemoryStatusEx(&mut mem) };

        const GB: f64 = 1024.0 * 1024.0 * 1024.0;
        let total_gb = mem.ullTotalPhys as f64 / GB;
        let free_gb = mem.ullAvailPhys as f64 / GB;
        let used_gb = (total_gb - free_gb).max(0.0);
        let ram_pct = if mem.ullTotalPhys > 0 {
            ((mem.ullTotalPhys - mem.ullAvailPhys) as f64 * 100.0) / (mem.ullTotalPhys as f64)
        } else {
            mem.dwMemoryLoad as f64
        };

        let mut local_time = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut local_time) };

        let uptime_secs = unsafe { GetTickCount64() } / 1000;

        Self {
            ram_pct,
            ram_used_gb: used_gb,
            ram_total_gb: total_gb,
            ram_free_gb: free_gb,
            local_time,
            uptime_secs,
            battery: None,
            app_mem_mb: None,
        }
    }

    fn get_battery(&mut self) -> (f64, bool) {
        if let Some(b) = self.battery {
            return b;
        }
        let mut power = SYSTEM_POWER_STATUS::default();
        unsafe { GetSystemPowerStatus(&mut power) };
        let pct = if power.BatteryLifePercent <= 100 {
            power.BatteryLifePercent as f64
        } else {
            100.0
        };
        let ac = power.ACLineStatus == 1;
        let res = (pct, ac);
        self.battery = Some(res);
        res
    }

    pub fn get_app_mem_mb(&mut self) -> f64 {
        if let Some(m) = self.app_mem_mb {
            return m;
        }
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            PageFaultCount: 0,
            PeakWorkingSetSize: 0,
            WorkingSetSize: 0,
            QuotaPeakPagedPoolUsage: 0,
            QuotaPagedPoolUsage: 0,
            QuotaPeakNonPagedPoolUsage: 0,
            QuotaNonPagedPoolUsage: 0,
            PagefileUsage: 0,
            PeakPagefileUsage: 0,
        };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        let mb = (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0);
        self.app_mem_mb = Some(mb);
        mb
    }
}

pub fn evaluate_measures(
    defs: &[MeasureDef],
    sampler: &SystemSampler,
    ctx: &mut SnapshotContext,
    samples: &mut HashMap<String, MeasureSample>,
    max_history: usize,
) {
    for def in defs {
        let entry = samples.entry(def.name.clone()).or_default();
        let (val, default_min, default_max, text) = match &def.kind {
            MeasureKind::Time { format } => {
                (0.0, 0.0, 100.0, format_system_time(&ctx.local_time, format))
            }
            MeasureKind::Cpu => {
                let v = sampler.cpu_pct;
                (v, 0.0, 100.0, format!("{v:.0}"))
            }
            MeasureKind::Ram { field } => match field {
                RamField::Percent => (ctx.ram_pct, 0.0, 100.0, format!("{:.0}", ctx.ram_pct)),
                RamField::UsedGB => (
                    ctx.ram_used_gb,
                    0.0,
                    ctx.ram_total_gb.max(1.0),
                    format!("{:.1}", ctx.ram_used_gb),
                ),
                RamField::TotalGB => (
                    ctx.ram_total_gb,
                    0.0,
                    ctx.ram_total_gb.max(1.0),
                    format!("{:.1}", ctx.ram_total_gb),
                ),
                RamField::FreeGB => (
                    ctx.ram_free_gb,
                    0.0,
                    ctx.ram_total_gb.max(1.0),
                    format!("{:.1}", ctx.ram_free_gb),
                ),
            },
            MeasureKind::Disk { drive, field } => {
                let (used_gb, free_gb, total_gb, pct) = query_disk(drive);
                match field {
                    DiskField::Percent => (pct, 0.0, 100.0, format!("{pct:.0}")),
                    DiskField::UsedGB => (used_gb, 0.0, total_gb.max(1.0), format!("{used_gb:.0}")),
                    DiskField::FreeGB => (free_gb, 0.0, total_gb.max(1.0), format!("{free_gb:.0}")),
                    DiskField::TotalGB => {
                        (total_gb, 0.0, total_gb.max(1.0), format!("{total_gb:.0}"))
                    }
                }
            }
            MeasureKind::NetIn { unit } => {
                let bps = sampler.net_in_bps;
                (bps, 0.0, 10_000_000.0, format_net_speed(bps, *unit))
            }
            MeasureKind::NetOut { unit } => {
                let bps = sampler.net_out_bps;
                (bps, 0.0, 10_000_000.0, format_net_speed(bps, *unit))
            }
            MeasureKind::NetType => (0.0, 0.0, 1.0, sampler.net_type.clone()),
            MeasureKind::NetName => (0.0, 0.0, 1.0, sampler.net_name.clone()),
            MeasureKind::MediaTitle => (0.0, 0.0, 1.0, sampler.media.title.clone()),
            MeasureKind::MediaArtist => (0.0, 0.0, 1.0, sampler.media.artist.clone()),
            MeasureKind::MediaStatus => {
                let st = if !sampler.media.has_session {
                    "IDLE"
                } else if sampler.media.is_playing {
                    "PLAYING"
                } else {
                    "PAUSED"
                };
                (
                    if sampler.media.is_playing { 1.0 } else { 0.0 },
                    0.0,
                    1.0,
                    st.to_string(),
                )
            }
            MeasureKind::Battery { field } => {
                let (battery_pct, battery_ac) = ctx.get_battery();
                match field {
                    BatteryField::Percent => {
                        (battery_pct, 0.0, 100.0, format!("{:.0}", battery_pct))
                    }
                    BatteryField::Status => {
                        let s = if battery_ac { "AC" } else { "BAT" };
                        (if battery_ac { 1.0 } else { 0.0 }, 0.0, 1.0, s.to_string())
                    }
                }
            }
            MeasureKind::Uptime => (
                ctx.uptime_secs as f64,
                0.0,
                86400.0,
                format_uptime(ctx.uptime_secs),
            ),
            MeasureKind::BootTime => (
                sampler.boot_ms,
                0.0,
                100.0,
                format!("{:.1}ms", sampler.boot_ms),
            ),
            MeasureKind::AppMemory => {
                let mb = ctx.get_app_mem_mb();
                (mb, 0.0, 64.0, format!("{:.1} MB", mb))
            }
        };

        entry.value = val;
        entry.min = def.min_value.unwrap_or(default_min);
        entry.max = def.max_value.unwrap_or(default_max);
        entry.text = text;
        if max_history > 0 {
            entry.history.push_back(val);
            while entry.history.len() > max_history {
                entry.history.pop_front();
            }
        }
    }
}

fn classify_net_row(row: &MIB_IF_ROW2, cached_ssid: Option<&str>) -> (String, String, u8) {
    let alias = utf16_z_to_string(&row.Alias);
    let desc = utf16_z_to_string(&row.Description);
    let combined = format!("{} {}", alias, desc).to_ascii_lowercase();

    if row.Type == 71 {
        let name = cached_ssid.map(str::to_string).unwrap_or_else(|| {
            if alias.is_empty() { "Wi-Fi".to_string() } else { alias }
        });
        return ("Wi-Fi".to_string(), name, 3);
    }

    if combined.contains("rndis")
        || combined.contains("usb")
        || combined.contains("ncm")
        || combined.contains("apple mobile")
        || combined.contains("android")
        || combined.contains("tether")
    {
        let name = if alias.is_empty() {
            if desc.is_empty() { "USB Device".to_string() } else { desc }
        } else {
            alias
        };
        return ("USB Tethering".to_string(), name, 4);
    }

    if combined.contains("bluetooth") || combined.contains("pan") {
        let name = if alias.is_empty() { "Bluetooth PAN".to_string() } else { alias };
        return ("Bluetooth".to_string(), name, 1);
    }

    let name = if alias.is_empty() {
        if desc.is_empty() { "Ethernet".to_string() } else { desc }
    } else {
        alias
    };
    ("Ethernet".to_string(), name, 5)
}

fn query_wifi_ssid(if_guid: &GUID) -> Option<String> {
    let mut neg_ver = 0u32;
    let mut handle = 0isize;
    if unsafe { WlanOpenHandle(2, ptr::null_mut(), &mut neg_ver, &mut handle) } != 0 || handle == 0 {
        return None;
    }

    let mut list: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
    let mut result = None;

    if unsafe { WlanEnumInterfaces(handle, ptr::null_mut(), &mut list) } == 0 && !list.is_null() {
        unsafe {
            let count = (*list).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), count);
            for info in infos {
                if wlan_interface_matches(&info.InterfaceGuid, if_guid, info.isState) {
                    let mut size = 0u32;
                    let mut data: *mut std::ffi::c_void = ptr::null_mut();
                    let mut op_type = 0u32;
                    if WlanQueryInterface(
                        handle,
                        &info.InterfaceGuid,
                        WLAN_INTF_OPCODE_CURRENT_CONNECTION,
                        ptr::null_mut(),
                        &mut size,
                        &mut data,
                        &mut op_type,
                    ) == 0
                        && !data.is_null()
                    {
                        let conn = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                        let ssid_len = (conn.wlanAssociationAttributes.dot11Ssid.uSSIDLength as usize).min(32);
                        if ssid_len > 0 {
                            let s = String::from_utf8_lossy(
                                &conn.wlanAssociationAttributes.dot11Ssid.ucSSID[..ssid_len],
                            )
                            .trim()
                            .to_string();
                            if !s.is_empty() {
                                result = Some(s);
                            }
                        }
                        WlanFreeMemory(data);
                    }
                    if result.is_some() {
                        break;
                    }
                }
            }
            WlanFreeMemory(list as *mut _);
        }
    }

    unsafe { WlanCloseHandle(handle, ptr::null_mut()) };
    result
}

#[inline]
pub fn wlan_interface_matches(info_guid: &GUID, target_guid: &GUID, is_state: i32) -> bool {
    *info_guid == *target_guid && is_state == 1
}

fn query_disk(drive: &str) -> (f64, f64, f64, f64) {
    let wide = to_wide(drive);
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) } == 0
        || total == 0
    {
        return (0.0, 0.0, 0.0, 0.0);
    }
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let total_gb = total as f64 / GB;
    let free_gb = free as f64 / GB;
    let used_gb = (total.saturating_sub(free)) as f64 / GB;
    let pct = (total.saturating_sub(free) as f64 * 100.0) / (total as f64);
    (used_gb, free_gb, total_gb, pct)
}

pub fn format_net_speed(bytes_per_sec: f64, unit: NetUnit) -> String {
    match unit {
        NetUnit::KB => format!("{:.0} KB/s", bytes_per_sec / 1024.0),
        NetUnit::MB => format!("{:.2} MB/s", bytes_per_sec / (1024.0 * 1024.0)),
        NetUnit::Mbps => format!("{:.1} Mbps", bytes_per_sec * 8.0 / 1_000_000.0),
        NetUnit::Bits => {
            let bits = bytes_per_sec * 8.0;
            if bits < 1_000.0 {
                format!("{:.0} bps", bits)
            } else if bits < 1_000_000.0 {
                format!("{:.0} Kbps", bits / 1_000.0)
            } else if bits < 1_000_000_000.0 {
                format!("{:.1} Mbps", bits / 1_000_000.0)
            } else {
                format!("{:.2} Gbps", bits / 1_000_000_000.0)
            }
        }
        NetUnit::Auto => {
            if bytes_per_sec < 1024.0 {
                format!("{:.0} B/s", bytes_per_sec)
            } else if bytes_per_sec < 1024.0 * 1024.0 {
                format!("{:.0} KB/s", bytes_per_sec / 1024.0)
            } else {
                format!("{:.1} MB/s", bytes_per_sec / (1024.0 * 1024.0))
            }
        }
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn format_system_time(st: &SYSTEMTIME, fmt: &str) -> String {
    const DAYS_LONG: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const DAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS_LONG: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const MONTHS_SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let mut out = String::with_capacity(fmt.len() + 16);
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('H') => push_2(&mut out, st.wHour),
            Some('I') => {
                let h12 = match st.wHour % 12 {
                    0 => 12,
                    h => h,
                };
                push_2(&mut out, h12);
            }
            Some('M') => push_2(&mut out, st.wMinute),
            Some('S') => push_2(&mut out, st.wSecond),
            Some('p') => out.push_str(if st.wHour < 12 { "AM" } else { "PM" }),
            Some('P') => out.push_str(if st.wHour < 12 { "am" } else { "pm" }),
            Some('d') => push_2(&mut out, st.wDay),
            Some('m') => push_2(&mut out, st.wMonth),
            Some('Y') => out.push_str(&format!("{:04}", st.wYear)),
            Some('y') => push_2(&mut out, st.wYear % 100),
            Some('A') => out.push_str(DAYS_LONG.get(st.wDayOfWeek as usize).unwrap_or(&"")),
            Some('a') => out.push_str(DAYS_SHORT.get(st.wDayOfWeek as usize).unwrap_or(&"")),
            Some('B') => {
                let idx = st.wMonth.saturating_sub(1) as usize;
                out.push_str(MONTHS_LONG.get(idx).unwrap_or(&""));
            }
            Some('b') => {
                let idx = st.wMonth.saturating_sub(1) as usize;
                out.push_str(MONTHS_SHORT.get(idx).unwrap_or(&""));
            }
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

#[inline]
fn push_2(out: &mut String, v: u16) {
    out.push(char::from(b'0' + ((v / 10) % 10) as u8));
    out.push(char::from(b'0' + (v % 10) as u8));
}

/// Replace `%MeasureName%` tokens in a meter string.
pub fn interpolate_text(template: &str, samples: &HashMap<String, MeasureSample>) -> String {
    if !template.contains('%') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let key = &after[..end];
            if let Some(sample) = samples.get(key) {
                out.push_str(&sample.text);
                rest = &after[end + 1..];
            } else if key.is_empty() {
                out.push('%');
                rest = &after[end + 1..];
            } else {
                // Unknown token — keep literal '%' and continue scanning after it
                // so strings like "%MeasureCpu%%" work cleanly!
                out.push('%');
                rest = after;
            }
        } else {
            out.push('%');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_interpolate_text() {
        let mut samples = HashMap::new();
        samples.insert(
            "MeasureCpu".to_string(),
            MeasureSample {
                value: 37.0,
                text: "37".to_string(),
                ..Default::default()
            },
        );
        samples.insert(
            "MeasureRam".to_string(),
            MeasureSample {
                value: 64.0,
                text: "64".to_string(),
                ..Default::default()
            },
        );

        assert_eq!(
            interpolate_text("CPU %MeasureCpu%% | RAM %MeasureRam%%", &samples),
            "CPU 37% | RAM 64%"
        );
        assert_eq!(interpolate_text("100%%", &samples), "100%");
    }

    #[test]
    fn test_format_system_time() {
        let st = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDayOfWeek: 1,
            wDay: 14,
            wHour: 17,
            wMinute: 5,
            wSecond: 9,
            wMilliseconds: 0,
        };
        assert_eq!(format_system_time(&st, "%I:%M:%S %p"), "05:05:09 PM");
        assert_eq!(format_system_time(&st, "%A, %b %d %Y"), "Monday, Dec 14 2026");
    }

    #[test]
    fn test_format_net_and_uptime() {
        assert_eq!(format_net_speed(512.0, NetUnit::Auto), "512 B/s");
        assert_eq!(format_net_speed(2048.0, NetUnit::Auto), "2 KB/s");
        assert_eq!(
            format_net_speed(2.5 * 1024.0 * 1024.0, NetUnit::Auto),
            "2.5 MB/s"
        );
        assert_eq!(format_net_speed(10_000_000.0, NetUnit::Mbps), "80.0 Mbps");
        assert_eq!(format_net_speed(10_000_000.0, NetUnit::Bits), "80.0 Mbps");
        assert_eq!(format_net_speed(25_000.0, NetUnit::Bits), "200 Kbps");
        assert_eq!(format_uptime(90061), "1d 1h 1m");
    }

    #[test]
    fn test_wlan_interface_matches_requires_both_guid_and_state() {
        let g1 = GUID {
            data1: 1,
            data2: 2,
            data3: 3,
            data4: [4; 8],
        };
        let g2 = GUID {
            data1: 9,
            data2: 2,
            data3: 3,
            data4: [4; 8],
        };
        assert!(wlan_interface_matches(&g1, &g1, 1));
        assert!(!wlan_interface_matches(&g1, &g1, 0));
        assert!(!wlan_interface_matches(&g2, &g1, 1));
    }
}

