//! A tiny built-in Happ: uses Happ's subscription and Xray core directly, with server choice.
use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};

const UA: &str = "Happ/4.8.17/657/Windows/x64";
const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HappServer {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct HappState {
    pub servers: Vec<HappServer>,
    pub selected: Option<String>,
    pub connected: bool,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    config: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Cache {
    fetched_at: i64,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct ProxyBackup {
    enable: Option<u32>,
    server: Option<String>,
    bypass: Option<String>,
    autoconfig: Option<String>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn data(name: &str) -> PathBuf {
    crate::util::data_dir().join(name)
}
fn cache_path() -> PathBuf {
    data("happ_servers.json")
}
fn selected_path() -> PathBuf {
    data("happ_selected.txt")
}
fn pid_path() -> PathBuf {
    data("happ-xray.pid")
}
fn proxy_path() -> PathBuf {
    data("happ-proxy.json")
}

fn load_cache() -> Cache {
    std::fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn servers_of(cache: &Cache) -> Vec<HappServer> {
    cache.entries.iter().map(|e| HappServer { id: e.id.clone(), name: e.name.clone() }).collect()
}

fn app_root() -> Option<PathBuf> {
    let mut paths = vec![
        PathBuf::from(r"C:\Program Files\FlyFrogLLC\Happ"),
        PathBuf::from(r"C:\Program Files (x86)\FlyFrogLLC\Happ"),
    ];
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Ok(root) = std::env::var(var) {
            paths.push(PathBuf::from(root).join("FlyFrogLLC").join("Happ"));
        }
    }
    paths.into_iter().find(|p| p.join("core").join("xray.exe").is_file())
}
fn xray_exe() -> Option<PathBuf> {
    app_root().map(|p| p.join("core").join("xray.exe")).filter(|p| p.is_file())
}

fn subscription_urls() -> Vec<String> {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return vec![] };
    let log = PathBuf::from(local).join("Happ").join("logs").join("subscription_log.txt");
    let Ok(text) = std::fs::read_to_string(log) else { return vec![] };
    let mut urls = Vec::new();
    for line in text.lines().rev() {
        if let Some((_, rest)) = line.split_once("starting update from: ") {
            let url = rest.trim();
            if url.starts_with("https://") && !urls.iter().any(|u| u == url) {
                urls.push(url.to_owned());
                if urls.len() >= 4 {
                    break;
                }
            }
        }
    }
    urls
}

pub fn installed() -> bool {
    xray_exe().is_some() || !load_cache().entries.is_empty() || !subscription_urls().is_empty()
}

pub fn cached_servers() -> Vec<HappServer> {
    servers_of(&load_cache())
}

pub fn selected() -> Option<String> {
    let text = std::fs::read_to_string(selected_path()).ok()?;
    let id = text.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

pub fn select(id: &str) {
    let _dir = std::fs::create_dir_all(crate::util::data_dir());
    let _ = std::fs::write(selected_path(), id);
}

/// Load servers from cache; only go to the network when the cache is missing or older than `max_age`.
pub fn refresh_servers(max_age: i64) -> Result<Vec<HappServer>, String> {
    let cache = load_cache();
    if max_age > 0 && !cache.entries.is_empty() && cache.fetched_at > 0 && crate::util::now() - cache.fetched_at < max_age {
        return Ok(servers_of(&cache));
    }
    let urls = subscription_urls();
    if urls.is_empty() {
        return if cache.entries.is_empty() { Err("Happ subscription was not found".into()) } else { Ok(servers_of(&cache)) };
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut last_error = None;
    for (u, url) in urls.iter().enumerate() {
        let body = match crate::web::get_with_agent(url, UA) {
            Ok(body) => body,
            Err(e) => {
                last_error = Some(format!("Happ subscription: {e}"));
                continue;
            }
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
            last_error = Some("Happ subscription is not JSON".into());
            continue;
        };
        let Some(list) = value.as_array() else {
            last_error = Some("Happ subscription is not a list of configs".into());
            continue;
        };
        for (i, item) in list.iter().enumerate() {
            if item.get("outbounds").is_none() {
                continue;
            }
            let name = item
                .get("remarks")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("name").and_then(|v| v.as_str()))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Server {}", i + 1));
            entries.push(Entry { id: format!("{u}:{i}"), name, config: item.clone() });
        }
    }
    if entries.is_empty() {
        return if cache.entries.is_empty() {
            Err(last_error.unwrap_or_else(|| "No servers in Happ subscription".into()))
        } else {
            Ok(servers_of(&cache))
        };
    }
    let new_cache = Cache { fetched_at: crate::util::now(), entries };
    let _ = std::fs::create_dir_all(crate::util::data_dir());
    if let Ok(bytes) = serde_json::to_vec(&new_cache) {
        let _ = smooth_core::store::write_atomic(&cache_path(), &bytes);
    }
    Ok(servers_of(&new_cache))
}

fn process_alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        ok && code == 259
    }
}

fn kill_pid(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) else { return false };
        let ok = TerminateProcess(h, 0).is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

fn read_pid() -> Option<u32> {
    std::fs::read_to_string(pid_path()).ok()?.trim().parse().ok()
}

fn kill_xray() {
    if let Some(pid) = read_pid() {
        if process_alive(pid) {
            let _ = kill_pid(pid);
            for _ in 0..10 {
                if !process_alive(pid) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let _ = std::fs::remove_file(pid_path());
}

fn notify_proxy_changed() {
    #[link(name = "wininet")]
    extern "system" {
        fn InternetSetOptionW(h: *mut core::ffi::c_void, option: u32, buffer: *const core::ffi::c_void, length: u32) -> i32;
    }
    unsafe {
        let _ = InternetSetOptionW(std::ptr::null_mut(), 39, std::ptr::null(), 0);
        let _ = InternetSetOptionW(std::ptr::null_mut(), 37, std::ptr::null(), 0);
    }
}

fn save_proxy_backup() {
    if proxy_path().exists() {
        return;
    }
    let backup = ProxyBackup {
        enable: crate::util::reg_u32(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyEnable"),
        server: crate::util::reg_text(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyServer"),
        bypass: crate::util::reg_text(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyOverride"),
        autoconfig: crate::util::reg_text(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNET_SETTINGS, "AutoConfigURL"),
    };
    let _dir = std::fs::create_dir_all(crate::util::data_dir());
    let _ = smooth_core::store::save(&proxy_path(), &backup);
}

fn apply_proxy(port: u16) {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let _ = crate::util::reg_set_u32(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyEnable", 1);
    let _ = crate::util::reg_set_text(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyServer", &format!("127.0.0.1:{port}"));
    let _ = crate::util::reg_set_text(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyOverride", "<local>;localhost;127.0.0.1");
    crate::util::reg_delete(HKEY_CURRENT_USER, INTERNET_SETTINGS, "AutoConfigURL");
    notify_proxy_changed();
}

fn restore_proxy() {
    let Ok(bytes) = std::fs::read(proxy_path()) else { return };
    let Ok(backup) = serde_json::from_slice::<ProxyBackup>(&bytes) else {
        let _ = std::fs::remove_file(proxy_path());
        return;
    };
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let _ = crate::util::reg_set_u32(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyEnable", backup.enable.unwrap_or(0));
    match backup.server {
        Some(v) => {
            let _ = crate::util::reg_set_text(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyServer", &v);
        }
        None => crate::util::reg_delete(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyServer"),
    }
    match backup.bypass {
        Some(v) => {
            let _ = crate::util::reg_set_text(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyOverride", &v);
        }
        None => crate::util::reg_delete(HKEY_CURRENT_USER, INTERNET_SETTINGS, "ProxyOverride"),
    }
    match backup.autoconfig {
        Some(v) => {
            let _ = crate::util::reg_set_text(HKEY_CURRENT_USER, INTERNET_SETTINGS, "AutoConfigURL", &v);
        }
        None => crate::util::reg_delete(HKEY_CURRENT_USER, INTERNET_SETTINGS, "AutoConfigURL"),
    }
    notify_proxy_changed();
    let _ = std::fs::remove_file(proxy_path());
}

pub fn connected() -> bool {
    let Some(pid) = read_pid() else { return false };
    if process_alive(pid) {
        return true;
    }
    let _ = std::fs::remove_file(pid_path());
    restore_proxy();
    false
}

/// Stop Smooth's Xray and put the Windows proxy settings back.
pub fn restore() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    kill_xray();
    restore_proxy();
}

pub fn disconnect() -> Result<(), String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    kill_xray();
    restore_proxy();
    Ok(())
}

fn http_port(config: &serde_json::Value) -> u16 {
    config
        .get("inbounds")
        .and_then(|v| v.as_array())
        .and_then(|list| {
            list.iter().find_map(|inbound| {
                let protocol = inbound.get("protocol")?.as_str()?;
                (protocol.eq_ignore_ascii_case("http")).then(|| inbound.get("port").and_then(|p| p.as_u64()))?
            })
        })
        .unwrap_or(10809)
        .clamp(1, u16::MAX as u64) as u16
}

pub fn connect(id: &str) -> Result<(), String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cache = load_cache();
    if cache.entries.is_empty() {
        refresh_servers(0)?;
        cache = load_cache();
    }
    let entry = cache
        .entries
        .iter()
        .find(|e| e.id == id)
        .or_else(|| cache.entries.first())
        .ok_or_else(|| "No Happ servers found".to_string())?
        .clone();
    let Some(exe) = xray_exe() else { return Err("Happ Xray core was not found".into()) };
    kill_xray();
    restore_proxy();
    select(&entry.id);

    let mut config = entry.config.clone();
    if let Some(obj) = config.as_object_mut() {
        obj.remove("remarks");
        obj.remove("meta");
    }
    let port = http_port(&config);
    let config_path = data("happ-xray.json");
    let bytes = serde_json::to_vec(&config).map_err(|e| format!("Xray config: {e}"))?;
    let _ = std::fs::create_dir_all(crate::util::data_dir());
    // Keep the selected config local; it is replaced on every connect.
    let _ = smooth_core::store::write_atomic(&config_path, &bytes).map_err(|e| format!("Xray config: {e}"))?;

    let log = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(data("happ-xray.log")).ok();
    let mut command = Command::new(&exe);
    command.current_dir(exe.parent().unwrap_or(Path::new("."))).arg("run").arg("-c").arg(&config_path).stdin(Stdio::null());
    match log {
        Some(file) => {
            let err = file.try_clone().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
            command.stdout(Stdio::from(file)).stderr(err);
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let child = command.creation_flags(0x08000000).spawn().map_err(|e| format!("Could not start Xray: {e}"))?;
    let pid = child.id();
    let _ = std::fs::write(pid_path(), pid.to_string());

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut ready = false;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(100));
        if !process_alive(pid) {
            break;
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok() {
            ready = true;
            break;
        }
    }
    if !ready {
        kill_xray();
        return Err("Xray did not start".into());
    }
    save_proxy_backup();
    apply_proxy(port);
    Ok(())
}
