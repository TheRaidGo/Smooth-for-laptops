//! Connection, Wi-Fi networks, Bluetooth.
use crate::Post;
use smooth_core::devices::Kind;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Devices::Bluetooth::*;
use windows::Devices::Enumeration::*;
use windows::Devices::Radios::*;
use windows::Networking::Connectivity::*;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Storage::FileSystem::ReadFile;
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Wifi {
    pub ssid: String,
    /// 0–100.
    pub signal: u32,
    pub secure: bool,
    pub known: bool,
    pub connected: bool,
    /// What Windows calls it; not always the name of the network.
    pub profile: String,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bluetooth {
    pub name: String,
    pub connected: bool,
    pub battery: Option<u8>,
    pub kind: Kind,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Net {
    pub vpn: Vec<Vpn>,
    pub online: bool,
    /// Name of the connection; the network's name on Wi-Fi.
    pub name: String,
    pub wireless: bool,
    /// 0–4.
    pub bars: u8,
    /// `None`: this computer has no such radio.
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub networks: Vec<Wifi>,
    pub scanning: bool,
    /// Windows wants the location permission before it lists networks.
    pub blocked: bool,
    /// The network that could not be joined last time.
    pub failed: Option<String>,
    pub devices: Vec<Bluetooth>,
}
#[derive(Clone, Debug)]
pub enum Cmd {
    Refresh,
    ToggleVpn(String, bool),
    VpnStatus(Vec<Vpn>),
    /// Look around for Wi-Fi networks.
    Scan,
    Scanned(Instant),
    /// List paired Bluetooth devices.
    Devices,
    WifiPower(bool),
    BluetoothPower(bool),
    Connect(String, Option<String>),
    /// See whether joining this network has worked; so many looks are left, and whether to forget on failure.
    Check(String, u8, bool),
    Disconnect,
}

fn radio(kind: RadioKind) -> Option<Radio> {
    Radio::GetRadiosAsync().ok()?.join().ok()?.into_iter().find(|r| r.Kind().is_ok_and(|k| k == kind))
}
fn power(kind: RadioKind, on: bool) {
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    if let Some(r) = radio(kind) {
        let _ = r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|a| a.join());
    }
}

fn status(n: &mut Net) {
    (n.online, n.name, n.wireless, n.bars) = (false, String::new(), false, 0);
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else { return };
    n.online = p.GetNetworkConnectivityLevel().is_ok_and(|l| l == NetworkConnectivityLevel::InternetAccess);
    n.wireless = p.IsWlanConnectionProfile().unwrap_or(false);
    n.name = p.ProfileName().map(|s| s.to_string()).unwrap_or_default();
    n.bars = p.GetSignalBars().and_then(|b| b.Value()).unwrap_or(4).min(4);
}

struct Entry {
    wifi: Wifi,
    auth: DOT11_AUTH_ALGORITHM,
    cipher: DOT11_CIPHER_ALGORITHM,
}
struct Wlan {
    handle: HANDLE,
    interface: GUID,
}
impl Wlan {
    fn open() -> Option<Wlan> {
        unsafe {
            let (mut v, mut h) = (0, HANDLE::default());
            if WlanOpenHandle(2, None, &mut v, &mut h) != 0 {
                return None;
            }
            let mut l = std::ptr::null_mut();
            let mut w = Wlan { handle: h, interface: GUID::zeroed() };
            if WlanEnumInterfaces(h, None, &mut l) != 0 || l.is_null() {
                return None;
            }
            let ifaces = std::slice::from_raw_parts((*l).InterfaceInfo.as_ptr(), (*l).dwNumberOfItems as usize);
            let picked = ifaces
                .iter()
                .find(|i| i.isState == wlan_interface_state_connected)
                .or_else(|| ifaces.iter().find(|i| i.isState != wlan_interface_state_not_ready))
                .or_else(|| ifaces.first())
                .map(|i| i.InterfaceGuid);
            WlanFreeMemory(l as _);
            picked.map(|interface| {
                w.interface = interface;
                w
            })
        }
    }
    fn entries(&self) -> std::result::Result<Vec<Entry>, u32> {
        unsafe {
            let mut l = std::ptr::null_mut();
            let r = WlanGetAvailableNetworkList(self.handle, &self.interface, 0, None, &mut l);
            if r != 0 || l.is_null() {
                return Err(r);
            }
            let mut out: Vec<Entry> = vec![];
            for n in std::slice::from_raw_parts((*l).Network.as_ptr(), (*l).dwNumberOfItems as usize) {
                let s = &n.dot11Ssid;
                let ssid = String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).into_owned();
                if ssid.is_empty() {
                    continue;
                }
                let w = Wifi {
                    ssid,
                    signal: n.wlanSignalQuality,
                    secure: n.bSecurityEnabled.as_bool(),
                    known: n.dwFlags & 2 != 0,
                    connected: n.dwFlags & 1 != 0,
                    profile: crate::util::text(&n.strProfileName),
                };
                match out.iter_mut().find(|o| o.wifi.ssid == w.ssid) {
                    Some(o) => {
                        if (!o.wifi.secure && w.secure) || (w.secure == o.wifi.secure && w.signal > o.wifi.signal) {
                            o.auth = n.dot11DefaultAuthAlgorithm;
                            o.cipher = n.dot11DefaultCipherAlgorithm;
                        }
                        o.wifi.signal = o.wifi.signal.max(w.signal);
                        o.wifi.known |= w.known;
                        // Two different ones can have the same name. Better to ask for a password in vain.
                        o.wifi.secure |= w.secure;
                        if o.wifi.profile.is_empty() {
                            o.wifi.profile = w.profile;
                        }
                        o.wifi.connected |= w.connected;
                    }
                    None => out.push(Entry { wifi: w, auth: n.dot11DefaultAuthAlgorithm, cipher: n.dot11DefaultCipherAlgorithm }),
                }
            }
            WlanFreeMemory(l as _);
            out.sort_by_key(|e| (!e.wifi.connected, !e.wifi.known, std::cmp::Reverse(e.wifi.signal)));
            Ok(out)
        }
    }
    fn read(&self, net: &mut Net) {
        match self.list() {
            Ok(l) => (net.networks, net.blocked) = (l, false),
            Err(e) => net.blocked = e == ERROR_ACCESS_DENIED.0,
        }
    }
    fn list(&self) -> std::result::Result<Vec<Wifi>, u32> {
        self.entries().map(|v| v.into_iter().map(|e| e.wifi).collect())
    }
    /// `Some(forget_on_fail)` when a connection attempt started.
    fn connect(&self, ssid: &str, password: Option<&str>) -> Option<bool> {
        let entries = self.entries().unwrap_or_default();
        // Gone since the list was shown.
        let e = entries.iter().find(|e| e.wifi.ssid == ssid)?;
        let save = |xml: String, replace: bool| unsafe {
            let mut why = 0;
            WlanSetProfile(self.handle, &self.interface, 0, &HSTRING::from(xml), None, replace, None, &mut why) == 0
        };
        let (name, forget_on_fail) = match password {
            Some(p) => {
                let xml = profile_for(ssid, p, e.auth, e.cipher)?;
                if !save(xml, true) {
                    return None;
                }
                (ssid, !e.wifi.known)
            }
            None if e.wifi.known => (e.wifi.profile.as_str(), false),
            None if !e.wifi.secure => {
                let xml = profile_for(ssid, "", e.auth, e.cipher)?;
                if !save(xml, false) {
                    return None;
                }
                (ssid, false)
            }
            None => return None,
        };
        let name = HSTRING::from(name);
        let c = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: PCWSTR(name.as_ptr()), dot11BssType: dot11_BSS_type_any, ..Default::default() };
        if unsafe { WlanConnect(self.handle, &self.interface, &c, None) } != 0 {
            if forget_on_fail {
                self.forget(ssid);
            }
            return None;
        }
        Some(forget_on_fail)
    }
    fn forget(&self, profile: &str) {
        unsafe {
            WlanDeleteProfile(self.handle, &self.interface, &HSTRING::from(profile), None);
        }
    }
}
impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.handle, None);
        }
    }
}

// WlanScan returns before Windows has a new list. Keep the handle until the
// answer, without holding up requests to join a network or switch Wi-Fi off.
struct Scan {
    // Dropped first: WlanCloseHandle waits for callbacks using `notice`.
    wlan: Wlan,
    notice: Arc<Notice>,
}
struct Notice {
    interface: GUID,
    until: Instant,
    tx: Sender<Cmd>,
}
unsafe extern "system" fn scanned(data: *mut L2_NOTIFICATION_DATA, context: *mut std::ffi::c_void) {
    let (Some(d), Some(n)) = (unsafe { data.as_ref() }, unsafe { context.cast::<Notice>().as_ref() }) else { return };
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_ACM || d.InterfaceGuid != n.interface {
        return;
    }
    let code = WLAN_NOTIFICATION_ACM(d.NotificationCode as i32);
    if code == wlan_notification_acm_scan_complete || code == wlan_notification_acm_scan_fail {
        let _ = n.tx.send(Cmd::Scanned(n.until));
    }
}
impl Scan {
    fn start(wlan: Wlan, tx: Sender<Cmd>) -> Option<Self> {
        let notice = Arc::new(Notice { interface: wlan.interface, until: Instant::now() + Duration::from_secs(4), tx });
        let scan = Self { wlan, notice };
        let w = &scan.wlan;
        unsafe {
            // If notifications are unavailable the deadline still gives us one fresh read.
            WlanRegisterNotification(w.handle, WLAN_NOTIFICATION_SOURCE_ACM, false, Some(scanned), Some(Arc::as_ptr(&scan.notice).cast()), None, None);
            (WlanScan(w.handle, &w.interface, None, None, None) == 0).then_some(scan)
        }
    }
    fn next(rx: &Receiver<Cmd>, until: Option<Instant>) -> Option<Cmd> {
        let Some(until) = until else { return rx.recv().ok() };
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => Some(Cmd::Scanned(until)),
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }
}

fn profile_for(ssid: &str, password: &str, auth: DOT11_AUTH_ALGORITHM, cipher: DOT11_CIPHER_ALGORITHM) -> Option<String> {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let enc = if cipher == DOT11_CIPHER_ALGO_TKIP { "TKIP" } else { "AES" };
    let (auth_name, enc_name, mode, has_key) = match auth {
        DOT11_AUTH_ALGO_80211_OPEN => ("open", "none", "manual", false),
        DOT11_AUTH_ALGO_WPA3_SAE => ("WPA3SAE", "AES", "auto", true),
        DOT11_AUTH_ALGO_RSNA_PSK => ("WPA2PSK", enc, "auto", true),
        DOT11_AUTH_ALGO_WPA_PSK => ("WPAPSK", enc, "auto", true),
        _ => return None,
    };
    if has_key && password.is_empty() {
        return None;
    }
    let key = if has_key { format!("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", esc(password)) } else { String::new() };
    // Anybody can put up an open network with the same name, so those are never joined unasked.
    let s = esc(ssid);
    Some(format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{s}</name><SSIDConfig><SSID><name>{s}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security><authEncryption><authentication>{auth_name}</authentication><encryption>{enc_name}</encryption><useOneX>false</useOneX></authEncryption>{key}</security></MSM></WLANProfile>"))
}

pub(crate) fn paired() -> Vec<Bluetooth> {
    const CONNECTED: &HSTRING = h!("System.Devices.Aep.IsConnected");
    const CATEGORY: &HSTRING = h!("System.Devices.Aep.Category");
    const BATTERY: &HSTRING = h!("{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2");
    let ask = |selector: Result<HSTRING>| -> Result<Vec<Bluetooth>> {
        let props: windows_collections::IIterable<HSTRING> = vec![CONNECTED.clone(), CATEGORY.clone()].into();
        let all = DeviceInformation::FindAllAsyncAqsFilterAndAdditionalProperties(&selector?, &props)?.join()?;
        Ok(all
            .into_iter()
            .filter_map(|d| {
                let on = d.Properties().ok()?.Lookup(CONNECTED).ok().and_then(|v| v.cast::<windows::Foundation::IReference<bool>>().ok()?.Value().ok()).unwrap_or(false);
                let mut filed = windows::core::Array::new();
                if let Some(v) = d.Properties().ok()?.Lookup(CATEGORY).ok().and_then(|v| v.cast::<windows::Foundation::IPropertyValue>().ok()) {
                    let _ = v.GetStringArray(&mut filed);
                }
                let filed: Vec<String> = filed.iter().map(|c: &HSTRING| c.to_string()).collect();
                let name = d.Name().ok()?.to_string();
                Some(Bluetooth { kind: Kind::guess(&filed, &name), name, connected: on, battery: None })
            })
            .collect())
    };
    let mut out = ask(BluetoothDevice::GetDeviceSelectorFromPairingState(true)).unwrap_or_default();
    for d in ask(BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)).unwrap_or_default() {
        match out.iter_mut().find(|o| o.name == d.name) {
            Some(o) => o.connected |= d.connected,
            None => out.push(d),
        }
    }
    // Battery levels hang on a driver-level device with a similar name.
    if out.iter().any(|d| d.connected) {
        let levels = || -> Result<Vec<(String, u8)>> {
            let props: windows_collections::IIterable<HSTRING> = vec![BATTERY.clone()].into();
            let all = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(h!("System.Devices.DeviceInstanceId:~<\"BTH\""), &props, DeviceInformationKind::Device)?.join()?;
            Ok(all
                .into_iter()
                .filter_map(|d| {
                    let v = d.Properties().ok()?.Lookup(BATTERY).ok()?.cast::<windows::Foundation::IReference<u8>>().ok()?.Value().ok()?;
                    Some((d.Name().ok()?.to_string(), v))
                })
                .collect())
        };
        for (name, v) in levels().unwrap_or_default() {
            if let Some(d) = out.iter_mut().find(|d| d.connected && name.starts_with(&d.name)) {
                d.battery = Some(v.min(100));
            }
        }
    }
    out.retain(|d| !d.name.is_empty());
    out.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    out
}

pub const HAPP: &str = "Happ";

#[derive(Clone, Debug, PartialEq)]
pub struct Vpn {
    pub name: String,
    pub connected: bool,
    pub happ: bool,
}
impl Vpn {
    fn windows(name: String, connected: bool) -> Vpn {
        Vpn { name, connected, happ: false }
    }
    fn happ(connected: bool) -> Vpn {
        Vpn { name: HAPP.into(), connected, happ: true }
    }
}

pub fn edit_vpn(name: &str) -> Result<()> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellDispatch, Shell};

    unsafe {
        let shell: IShellDispatch = CoCreateInstance(&Shell, None, CLSCTX_INPROC_SERVER)?;
        // CSIDL_CONNECTIONS is the Network Connections folder.
        let items = shell.NameSpace(&49i32.into())?.Items()?;
        for index in 0..items.Count()? {
            let item = items.Item(&index.into())?;
            if item.Name()?.to_string() == name {
                return item.InvokeVerb(&BSTR::from("properties").into());
            }
        }
    }
    Err(Error::from_hresult(E_FAIL))
}

fn happ_exe() -> Option<PathBuf> {
    let mut paths = vec![
        PathBuf::from(r"C:\Program Files\FlyFrogLLC\Happ\Happ.exe"),
        PathBuf::from(r"C:\Program Files (x86)\FlyFrogLLC\Happ\Happ.exe"),
    ];
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Ok(root) = std::env::var(var) {
            paths.push(PathBuf::from(root).join("FlyFrogLLC").join("Happ").join("Happ.exe"));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        paths.push(PathBuf::from(&local).join("Programs").join("Happ").join("Happ.exe"));
        paths.push(PathBuf::from(local).join("Happ").join("Happ.exe"));
    }
    paths.into_iter().find(|p| p.is_file())
}

fn happ_installed() -> bool {
    happ_exe().is_some()
}

pub fn open_vpn(name: &str) -> Result<()> {
    if name == HAPP {
        if crate::util::open("happ://open") {
            return Ok(());
        }
        if let Some(exe) = happ_exe() {
            use std::os::windows::process::CommandExt;
            if std::process::Command::new(exe).arg("happ://open").creation_flags(0x08000000).spawn().is_ok() {
                return Ok(());
            }
        }
        return Err(Error::from_hresult(E_FAIL));
    }
    edit_vpn(name)
}

static HAPP_STARTED: AtomicBool = AtomicBool::new(false);

/// Happ only honours this for `--autostart`; Smooth passes that so the window stays out of the way.
fn happ_start_minimized() {
    let _ = crate::util::reg_set_text(
        windows::Win32::System::Registry::HKEY_CURRENT_USER,
        r"Software\Happ\OrganizationDefaults\Preferences\AdvancedSettings",
        "startMinimized",
        "true",
    );
}

fn happ_command(action: &str, autostart: bool) -> bool {
    let uri = format!("happ://{action}");
    if let Some(exe) = happ_exe() {
        use std::os::windows::process::CommandExt;
        let mut command = std::process::Command::new(exe);
        if autostart {
            command.arg("--autostart");
        }
        if command.arg(&uri).creation_flags(0x08000000).spawn().is_ok() {
            return true;
        }
    }
    crate::util::open(&uri)
}

/// The interface processes of Happ, not just its service.
fn happ_pids() -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut pids = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return pids };
        if snapshot.is_invalid() {
            return pids;
        }
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case("Happ.exe") {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    pids
}

fn happ_process_running() -> bool {
    !happ_pids().is_empty()
}

/// Closing a deep link would show the window; ending our own process lets `happd` tear the tunnel down quietly.
fn stop_happ_process() -> bool {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    let mut stopped = false;
    for pid in happ_pids() {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                stopped |= TerminateProcess(process, 0).is_ok();
                let _ = CloseHandle(process);
            }
        }
    }
    stopped
}

/// Start Happ only when it is needed for a connection, and keep it in the tray.
fn connect_happ() -> bool {
    let running = happ_process_running();
    if !running {
        happ_start_minimized();
        if !happ_command("connect", true) {
            return false;
        }
        HAPP_STARTED.store(true, Ordering::Relaxed);
    } else if !happ_command("connect", false) {
        return false;
    }
    let on = wait_happ(true);
    if !on && HAPP_STARTED.swap(false, Ordering::Relaxed) {
        let _ = stop_happ_process();
    }
    on
}

fn disconnect_happ() -> bool {
    let ours = HAPP_STARTED.swap(false, Ordering::Relaxed);
    if !happ_process_running() {
        return true;
    }
    if ours {
        let _ = stop_happ_process();
        return wait_happ(false);
    }
    let _ = happ_command("disconnect", false);
    wait_happ(false)
}

fn happ_pipe_path() -> Option<String> {
    let mut session = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session).ok()? };
    Some(format!(r"\\.\pipe\happd-v2-{session}"))
}

/// Ask Happ's service whether its tunnel or core process is up.
fn happ_running() -> bool {
    let Some(path) = happ_pipe_path() else { return false };
    let Ok(mut pipe) = std::fs::OpenOptions::new().read(true).write(true).open(path) else { return false };
    let handle = HANDLE(pipe.as_raw_handle() as _);
    let requests = [
        r#"{"action":"client-hello","request-id":"0"}"#,
        r#"{"action":"list","request-id":"1"}"#,
        r#"{"action":"tun-status","request-id":"2"}"#,
        r#"{"action":"wg-status","request-id":"3"}"#,
    ];
    for req in requests {
        let len = req.len() as u32;
        let mut frame = Vec::with_capacity(4 + req.len());
        frame.extend_from_slice(&len.to_be_bytes());
        frame.extend_from_slice(req.as_bytes());
        if pipe.write_all(&frame).is_err() {
            return false;
        }
    }
    if pipe.flush().is_err() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(900);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (mut list, mut tun, mut wg) = (false, false, false);
    let (mut got_list, mut got_tun, mut got_wg) = (false, false, false);
    while Instant::now() < deadline && !(got_list && got_tun && got_wg) {
        let mut avail = 0u32;
        if unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut avail), None) }.is_err() {
            break;
        }
        if avail == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let want = (avail as usize).min(chunk.len());
        let mut got = 0u32;
        if unsafe { ReadFile(handle, Some(&mut chunk[..want]), Some(&mut got), None) }.is_err() || got == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..got as usize]);
        loop {
            if buf.len() < 4 {
                break;
            }
            let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if len > 1024 * 1024 {
                return false;
            }
            if buf.len() < 4 + len {
                break;
            }
            let text = String::from_utf8_lossy(&buf[4..4 + len]).into_owned();
            buf.drain(..4 + len);
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            let Some(id) = v.get("request-id").and_then(|x| x.as_str()) else { continue };
            match id {
                "1" => {
                    got_list = true;
                    list = v.get("processes").and_then(|x| x.as_array()).is_some_and(|a| !a.is_empty());
                }
                "2" => {
                    got_tun = true;
                    tun = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
                }
                "3" => {
                    got_wg = true;
                    wg = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
                }
                _ => {}
            }
        }
    }
    list || tun || wg
}

fn wait_happ(want: bool) -> bool {
    for _ in 0..40 {
        if happ_running() == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn windows_profiles() -> Vec<Vpn> {
    use std::os::windows::process::CommandExt;
    let script = r#"
        [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
        $profiles = @(Get-VpnConnection -ErrorAction SilentlyContinue) + @(Get-VpnConnection -AllUserConnection -ErrorAction SilentlyContinue)
        foreach ($vpn in $profiles) { "$($vpn.ConnectionStatus)|$($vpn.Name)" }
    "#;
    let Ok(output) = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (status, name) = line.split_once('|')?;
            Some(Vpn::windows(name.to_owned(), status == "Connected"))
        })
        .collect()
}

fn vpn_profiles() -> Vec<Vpn> {
    let mut profiles = windows_profiles();
    if happ_installed() {
        profiles.push(Vpn::happ(happ_running()));
    }
    profiles
}

fn disconnect_windows(name: &str) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("rasdial.exe")
        .args([name, "/disconnect"])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .status()
        .is_ok_and(|status| status.success())
}

fn switch_vpn(name: &str, disconnect: bool) {
    let profiles = vpn_profiles();
    let Some(target) = profiles.iter().find(|vpn| vpn.name == name) else { return };
    if target.connected != disconnect {
        return;
    }
    if target.happ {
        if disconnect {
            let _ = disconnect_happ();
            return;
        }
        for profile in profiles.iter().filter(|vpn| !vpn.happ && vpn.connected) {
            if !disconnect_windows(&profile.name) {
                return;
            }
        }
        let _ = connect_happ();
        return;
    }
    if disconnect {
        let _ = disconnect_windows(name);
        return;
    }
    if profiles.iter().any(|vpn| vpn.happ && vpn.connected) {
        disconnect_happ();
    }
    for profile in profiles.iter().filter(|vpn| !vpn.happ && vpn.connected && vpn.name != name) {
        if !disconnect_windows(&profile.name) {
            return;
        }
    }
    // Windows can still report the previous connection after rasdial exits.
    for _ in 0..5 {
        let current = windows_profiles();
        if !current.iter().any(|vpn| vpn.name == name) {
            return;
        }
        if current.iter().all(|vpn| !vpn.connected) {
            let _ = std::process::Command::new("rasphone.exe").args(["-d", name]).status();
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

pub fn start(post: Post<Net>) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let own = tx.clone();
    crate::util::thread("network", move || {
        let send = own.clone();
        let _ = NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
            let _ = send.send(Cmd::Refresh);
            Ok(())
        }));
        for kind in [RadioKind::WiFi, RadioKind::Bluetooth] {
            if let Some(r) = radio(kind) {
                let send = own.clone();
                let _ = r.StateChanged(&windows::Foundation::TypedEventHandler::new(move |_, _| {
                    let _ = send.send(Cmd::Refresh);
                    Ok(())
                }));
                // Keep it: the event dies with the object.
                std::mem::forget(r);
            }
        }
        let mut net = Net::default();
        let mut pending: Option<Scan> = None;
        let mut last = None;
        let mut checking_vpn = false;
        let mut pending_vpn = None;
        let mut vpn_at: Option<Instant> = None;
        let mut cmd = Cmd::Refresh;
        loop {
            let scan = matches!(cmd, Cmd::Scan);
            let devices = matches!(cmd, Cmd::Devices);
            match cmd {
                Cmd::Refresh if !checking_vpn => {
                    // Enumerating VPN profiles starts PowerShell and probes Happ; it is not urgent.
                    if vpn_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(20)) {
                        checking_vpn = true;
                        vpn_at = Some(Instant::now());
                        let sender = own.clone();
                        crate::util::thread("vpn", move || {
                            let _ = sender.send(Cmd::VpnStatus(vpn_profiles()));
                        });
                    }
                }
                Cmd::VpnStatus(profiles) => {
                    checking_vpn = false;
                    vpn_at = Some(Instant::now());
                    net.vpn = profiles;
                }
                Cmd::ToggleVpn(name, connected) => {
                    pending_vpn = Some((name, connected));
                }
                Cmd::Scanned(until) => {
                    // An answer can arrive just after its timeout, even during another scan.
                    if let Some(done) = pending.take_if(|s| s.notice.until == until) {
                        done.wlan.read(&mut net);
                    }
                }
                Cmd::WifiPower(on) => power(RadioKind::WiFi, on),
                Cmd::BluetoothPower(on) => power(RadioKind::Bluetooth, on),
                Cmd::Connect(ssid, pw) => {
                    net.failed = None;
                    match Wlan::open().and_then(|w| w.connect(&ssid, pw.as_deref())) {
                        Some(forget_on_fail) => later(&own, 1500, Cmd::Check(ssid, 10, forget_on_fail)),
                        None => net.failed = Some(ssid),
                    }
                    later(&own, 2500, Cmd::Scan);
                }
                Cmd::Check(ssid, left, forget_on_fail) => {
                    if let Some(w) = Wlan::open() {
                        let on = w.list().is_ok_and(|l| l.iter().any(|w| w.ssid == ssid && w.connected));
                        if on {
                            later(&own, 0, Cmd::Scan);
                        } else if left > 0 {
                            later(&own, 1500, Cmd::Check(ssid, left - 1, forget_on_fail));
                        } else {
                            // A wrong password must not stay, or nobody would be asked for the right one.
                            if forget_on_fail {
                                w.forget(&ssid);
                            }
                            net.failed = Some(ssid);
                            later(&own, 0, Cmd::Scan);
                        }
                    }
                }
                Cmd::Disconnect => unsafe {
                    if let Some(w) = Wlan::open() {
                        WlanDisconnect(w.handle, &w.interface, None);
                    }
                },
                _ => {}
            }
            if !checking_vpn {
                if let Some((name, disconnect)) = pending_vpn.take() {
                    checking_vpn = true;
                    let sender = own.clone();
                    crate::util::thread("vpn-toggle", move || {
                        switch_vpn(&name, disconnect);
                        let _ = sender.send(Cmd::VpnStatus(vpn_profiles()));
                    });
                }
            }
            status(&mut net);
            let on = |k| radio(k).map(|r| r.State().is_ok_and(|s| s == RadioState::On));
            (net.wifi, net.bluetooth) = (on(RadioKind::WiFi), on(RadioKind::Bluetooth));
            if net.wifi != Some(true) {
                pending = None;
            } else if scan && pending.is_none() {
                if let Some(w) = Wlan::open() {
                    w.read(&mut net);
                    if !net.blocked {
                        pending = Scan::start(w, own.clone());
                    }
                }
            }
            net.scanning = pending.is_some();
            if devices {
                net.devices = if net.bluetooth == Some(true) { paired() } else { vec![] };
            }
            if last.as_ref() != Some(&net) {
                last = Some(net.clone());
                post(net.clone());
            }
            let Some(c) = Scan::next(&rx, pending.as_ref().map(|s| s.notice.until)) else { break };
            cmd = c;
        }
    });
    tx
}
fn later(tx: &Sender<Cmd>, ms: u64, c: Cmd) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        let _ = tx.send(c);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_again_only_when_our_adapter_finishes_scanning() {
        let (tx, rx) = channel();
        let n = Notice { interface: GUID::from_u128(1), until: Instant::now(), tx };
        let notify = |interface, code: WLAN_NOTIFICATION_ACM| {
            let mut data = L2_NOTIFICATION_DATA { NotificationSource: WLAN_NOTIFICATION_SOURCE_ACM, NotificationCode: code.0 as u32, InterfaceGuid: interface, ..Default::default() };
            unsafe { scanned(&mut data, std::ptr::from_ref(&n).cast_mut().cast()) };
        };
        notify(GUID::from_u128(2), wlan_notification_acm_scan_complete);
        notify(n.interface, wlan_notification_acm_connection_complete);
        assert!(rx.try_recv().is_err());
        for code in [wlan_notification_acm_scan_complete, wlan_notification_acm_scan_fail] {
            notify(n.interface, code);
            assert!(matches!(rx.try_recv(), Ok(Cmd::Scanned(t)) if t == n.until));
        }
    }

    #[test]
    fn a_missing_notification_leaves_other_requests_free_and_still_updates_the_list() {
        let (tx, rx) = channel();
        tx.send(Cmd::Disconnect).unwrap();
        assert!(matches!(Scan::next(&rx, Some(Instant::now() + Duration::from_secs(4))), Some(Cmd::Disconnect)));
        let until = Instant::now();
        assert!(matches!(Scan::next(&rx, Some(until)), Some(Cmd::Scanned(t)) if t == until));
    }
    #[test]
    fn open_profile() {
        let p = profile_for("open", "", DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_NONE).unwrap();
        assert!(
            p.contains("<authentication>open</authentication>") && p.contains("<encryption>none</encryption>") && p.contains("<connectionMode>manual</connectionMode>") && !p.contains("sharedKey")
        );
    }
    #[test]
    fn wpa2_and_wpa_profiles() {
        let wpa2_aes = profile_for("home", "secret", DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP).unwrap();
        assert!(
            wpa2_aes.contains("<authentication>WPA2PSK</authentication>")
                && wpa2_aes.contains("<encryption>AES</encryption>")
                && wpa2_aes.contains("<connectionMode>auto</connectionMode>")
                && wpa2_aes.contains("<keyMaterial>secret</keyMaterial>")
        );
        let wpa2_tkip = profile_for("home", "secret", DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_TKIP).unwrap();
        assert!(wpa2_tkip.contains("<authentication>WPA2PSK</authentication>") && wpa2_tkip.contains("<encryption>TKIP</encryption>"));
        let wpa_aes = profile_for("old", "secret", DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_CCMP).unwrap();
        assert!(wpa_aes.contains("<authentication>WPAPSK</authentication>") && wpa_aes.contains("<encryption>AES</encryption>"));
        let wpa_tkip = profile_for("old", "secret", DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_TKIP).unwrap();
        assert!(wpa_tkip.contains("<authentication>WPAPSK</authentication>") && wpa_tkip.contains("<encryption>TKIP</encryption>"));
    }
    #[test]
    fn wpa3_sae_profile() {
        let p = profile_for("modern", "secret", DOT11_AUTH_ALGO_WPA3_SAE, DOT11_CIPHER_ALGO_CCMP).unwrap();
        assert!(
            p.contains("<authentication>WPA3SAE</authentication>") && p.contains("<encryption>AES</encryption>") && p.contains("<connectionMode>auto</connectionMode>") && p.contains("<sharedKey>")
        );
    }
    #[test]
    fn names_cannot_break_the_profile() {
        let p = profile_for("a<b>&\"c", "p&<w\">", DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP).unwrap();
        assert!(p.contains("<name>a&lt;b&gt;&amp;&quot;c</name>") && p.contains("<keyMaterial>p&amp;&lt;w&quot;&gt;</keyMaterial>"));
    }
    #[test]
    fn enterprise_and_empty_password_rejected() {
        for auth in [DOT11_AUTH_ALGO_RSNA, DOT11_AUTH_ALGO_WPA, DOT11_AUTH_ALGO_WPA3, DOT11_AUTH_ALGO_WPA3_ENT, DOT11_AUTH_ALGO_WPA3_ENT_192] {
            assert!(profile_for("corp", "secret", auth, DOT11_CIPHER_ALGO_CCMP).is_none());
        }
        for auth in [DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA_PSK, DOT11_AUTH_ALGO_WPA3_SAE] {
            assert!(profile_for("home", "", auth, DOT11_CIPHER_ALGO_CCMP).is_none());
        }
    }
}
