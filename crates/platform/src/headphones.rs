//! Noise cancellation for supported realme earbuds over their Bluetooth SPP port.
//!
//! Only the standard SPP COM port of a whitelisted model is opened, every session is validated
//! with read-only OPOv1 queries (product id, capability bitmap), and the port is closed when the
//! earbuds disconnect or the screen turns off. Polling runs only while the earbuds are connected
//! and someone can see the pill; otherwise the worker sleeps on its channel with no timer, port
//! or Bluetooth traffic.
use crate::Post;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Devices::Communication::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

const SPP_SERVICE: &str = "{00001101-0000-1000-8000-00805f9b34fb}";
const BTHENUM: &str = r"SYSTEM\CurrentControlSet\Enum\BTHENUM";
const CAP_ANC: u64 = 1 << 8;
const SUPPORTED_PRODUCTS: &[u32] = &[0x066812];
const QUERY_TIMEOUT: Duration = Duration::from_millis(650);
const READBACK_DELAY: Duration = Duration::from_millis(280);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AncMode {
    Off,
    Transparency,
    Light,
    Medium,
    Deep,
    Smart,
}
impl AncMode {
    pub const ALL: [AncMode; 6] = [AncMode::Off, AncMode::Transparency, AncMode::Smart, AncMode::Light, AncMode::Medium, AncMode::Deep];
    pub fn value(self) -> u8 {
        match self {
            AncMode::Off => 0x01,
            AncMode::Transparency => 0x02,
            AncMode::Light => 0x04,
            AncMode::Deep => 0x08,
            AncMode::Medium => 0x10,
            AncMode::Smart => 0x20,
        }
    }
    pub fn from_value(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(AncMode::Off),
            0x02 => Some(AncMode::Transparency),
            0x04 => Some(AncMode::Light),
            0x08 => Some(AncMode::Deep),
            0x10 => Some(AncMode::Medium),
            0x20 => Some(AncMode::Smart),
            _ => None,
        }
    }
    pub fn label_key(self) -> &'static str {
        match self {
            AncMode::Off => "Off",
            AncMode::Transparency => "Transparency",
            AncMode::Light => "Light ANC",
            AncMode::Medium => "Medium ANC",
            AncMode::Deep => "Deep ANC",
            AncMode::Smart => "Smart ANC",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AncError {
    NotConnected,
    NotInEar,
    Refused,
    NoResponse,
    Unsupported,
}
impl AncError {
    pub fn label_key(self) -> &'static str {
        match self {
            AncError::NotConnected => "Headphones are not connected",
            AncError::NotInEar => "Put the earbuds in your ears",
            AncError::Refused => "Headphones refused the mode",
            AncError::NoResponse => "Headphones did not answer",
            AncError::Unsupported => "Headphones are not supported",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    pub device: String,
    pub supported: bool,
    pub mode: Option<AncMode>,
    pub busy: bool,
    pub error: Option<AncError>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The earbuds are paired and currently connected. Nothing is opened while false.
    pub connected: bool,
    /// Screen is on and Smooth is not in a game. Pauses all monitoring while false.
    pub active: bool,
    /// The Sound panel is open, so changes should show up quickly.
    pub fast: bool,
    /// Battery saver is on; check less often over the same connection.
    pub slow: bool,
}

impl Monitor {
    fn interval(self) -> Duration {
        if self.fast {
            Duration::from_millis(800)
        } else if self.slow {
            Duration::from_millis(5000)
        } else {
            Duration::from_millis(2000)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    Refresh,
    Set(AncMode),
    Monitor(Monitor),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PortInfo {
    mac: String,
    name: String,
    port: String,
}
fn supported_name(name: &str) -> bool {
    name.trim().to_ascii_lowercase().contains("realme buds air8")
}

/// Whether this paired-device name belongs to a model whose ANC Smooth supports.
pub fn is_supported_name(name: &str) -> bool {
    supported_name(name)
}

fn mac_from_instance(instance: &str) -> Option<String> {
    let tail = instance.rsplit('&').next()?;
    let mac = tail.split('_').next()?;
    (mac.len() == 12 && mac.bytes().all(|b| b.is_ascii_hexdigit())).then(|| mac.to_ascii_uppercase())
}

fn bluetooth_name(mac: &str) -> String {
    let key = format!(r"{BTHENUM}\DEV_{mac}");
    for child in crate::util::reg_keys(HKEY_LOCAL_MACHINE, &key) {
        let path = format!(r"{key}\{child}");
        if let Some(name) = crate::util::reg_text(HKEY_LOCAL_MACHINE, &path, "FriendlyName").filter(|n| !n.is_empty()) {
            return name;
        }
    }
    crate::util::reg_text(HKEY_LOCAL_MACHINE, &key, "FriendlyName").unwrap_or_default()
}

fn find_ports() -> Vec<PortInfo> {
    let mut out = Vec::new();
    for class in crate::util::reg_keys(HKEY_LOCAL_MACHINE, BTHENUM) {
        let lower = class.to_ascii_lowercase();
        if !lower.starts_with(SPP_SERVICE) || lower.contains("localmfg") {
            continue;
        }
        let path = format!(r"{BTHENUM}\{class}");
        for instance in crate::util::reg_keys(HKEY_LOCAL_MACHINE, &path) {
            let Some(mac) = mac_from_instance(&instance) else { continue };
            let name = bluetooth_name(&mac);
            if !supported_name(&name) {
                continue;
            }
            let params = format!(r"{path}\{instance}\Device Parameters");
            let Some(port) = crate::util::reg_text(HKEY_LOCAL_MACHINE, &params, "PortName") else { continue };
            if !port.to_ascii_uppercase().starts_with("COM") {
                continue;
            }
            out.push(PortInfo { mac, port, name });
        }
    }
    out.sort_by(|a, b| a.port.cmp(&b.port));
    out.dedup_by(|a, b| a.mac.eq_ignore_ascii_case(&b.mac));
    out
}

fn encode_frame(cmd: u16, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.push(0xAA);
    out.push((7 + payload.len()) as u8);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&cmd.to_le_bytes());
    out.push(seq);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Frame {
    cmd: u16,
    payload: Vec<u8>,
}

/// Takes one complete OPOv1 frame from the front of `buf`, skipping garbage between frames.
fn parse_frame(buf: &mut Vec<u8>) -> Option<Frame> {
    loop {
        let Some(start) = buf.iter().position(|b| *b == 0xAA) else {
            buf.clear();
            return None;
        };
        if start > 0 {
            buf.drain(..start);
        }
        if buf.len() < 2 {
            return None;
        }
        let len = buf[1] as usize;
        if !(7..=160).contains(&len) {
            buf.drain(..1);
            continue;
        }
        let total = len + 2;
        if buf.len() < 9 {
            return None;
        }
        let data_len = u16::from_le_bytes([buf[7], buf[8]]) as usize;
        if data_len != len - 7 {
            buf.drain(..1);
            continue;
        }
        if buf.len() < total {
            return None;
        }
        let cmd = u16::from_le_bytes([buf[4], buf[5]]);
        let payload = buf[9..total].to_vec();
        buf.drain(..total);
        return Some(Frame { cmd, payload });
    }
}

fn parse_capabilities(payload: &[u8]) -> Option<u64> {
    if payload.len() < 9 || payload[0] != 0 {
        return None;
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&payload[1..9]);
    Some(u64::from_le_bytes(bytes))
}

fn parse_product(payload: &[u8]) -> Option<u32> {
    if payload.len() < 4 || payload[0] != 0 {
        return None;
    }
    Some(u32::from(payload[1]) | (u32::from(payload[2]) << 8) | (u32::from(payload[3]) << 16))
}

fn parse_anc_reply(payload: &[u8]) -> Option<AncMode> {
    if payload.len() < 4 || payload[0] != 0 {
        return None;
    }
    AncMode::from_value(payload[3])
}

fn parse_set_reply(payload: &[u8]) -> std::result::Result<(), AncError> {
    match payload.first().copied() {
        Some(0x00) => Ok(()),
        Some(0x0E) => Err(AncError::NotInEar),
        Some(_) => Err(AncError::Refused),
        None => Err(AncError::NoResponse),
    }
}

struct Port {
    file: Owned<HANDLE>,
    seq: u8,
    rx: Vec<u8>,
}
impl Port {
    fn open(name: &str) -> Option<Port> {
        unsafe {
            let path = HSTRING::from(format!(r"\\.\{name}"));
            let file = Owned::new(
                CreateFileW(&path, GENERIC_READ.0 | GENERIC_WRITE.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None).ok()?,
            );
            let mut dcb = DCB::default();
            BuildCommDCBW(w!("baud=115200 parity=N data=8 stop=1"), &mut dcb).ok()?;
            SetCommState(*file, &dcb).ok()?;
            let timeouts = COMMTIMEOUTS {
                ReadIntervalTimeout: u32::MAX,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 200,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 500,
            };
            SetCommTimeouts(*file, &timeouts).ok()?;
            let _ = PurgeComm(*file, PURGE_RXCLEAR | PURGE_TXCLEAR);
            Some(Port { file, seq: 0, rx: Vec::new() })
        }
    }

    fn write_all(&mut self, data: &[u8]) -> bool {
        let mut sent = 0usize;
        while sent < data.len() {
            let mut n = 0u32;
            // SAFETY: `data` and `n` stay valid for this synchronous call; the handle is open
            // for writing and has a finite write timeout.
            if unsafe { WriteFile(*self.file, Some(&data[sent..]), Some(&mut n), None) }.is_err() || n == 0 {
                return false;
            }
            sent += n as usize;
        }
        true
    }

    fn request(&mut self, cmd: u16, payload: &[u8], timeout: Duration) -> std::result::Result<Vec<u8>, AncError> {
        let frame = encode_frame(cmd, self.seq, payload);
        self.seq = self.seq.wrapping_add(1);
        // Drop frames from an earlier exchange before asking the next question.
        unsafe {
            let _ = PurgeComm(*self.file, PURGE_RXCLEAR);
        }
        self.rx.clear();
        if !self.write_all(&frame) {
            return Err(AncError::NoResponse);
        }
        let expected = cmd | 0x8000;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = parse_frame(&mut self.rx) {
                if frame.cmd == expected {
                    return Ok(frame.payload);
                }
                continue;
            }
            if Instant::now() >= deadline {
                return Err(AncError::NoResponse);
            }
            let mut buf = [0u8; 128];
            let mut n = 0u32;
            // SAFETY: `buf` and `n` stay valid for this synchronous read; the configured
            // read timeouts make it return after at most 200 ms without a byte.
            match unsafe { ReadFile(*self.file, Some(&mut buf), Some(&mut n), None) } {
                Ok(()) => {}
                Err(_) => return Err(AncError::NoResponse),
            }
            if n > 0 {
                self.rx.extend_from_slice(&buf[..n as usize]);
            }
        }
    }
}

fn validate(port: &mut Port) -> std::result::Result<AncMode, AncError> {
    let caps = port.request(0x0100, &[], QUERY_TIMEOUT)?;
    let bitmap = parse_capabilities(&caps).ok_or(AncError::Unsupported)?;
    if bitmap & CAP_ANC == 0 {
        return Err(AncError::Unsupported);
    }
    let product = port.request(0x0103, &[], QUERY_TIMEOUT)?;
    let id = parse_product(&product).ok_or(AncError::Unsupported)?;
    if !SUPPORTED_PRODUCTS.contains(&id) {
        return Err(AncError::Unsupported);
    }
    read_mode(port)
}

fn read_mode(port: &mut Port) -> std::result::Result<AncMode, AncError> {
    let reply = port.request(0x010C, &[0x01, 0x01], QUERY_TIMEOUT)?;
    parse_anc_reply(&reply).ok_or(AncError::NoResponse)
}

struct Session {
    info: PortInfo,
    port: Port,
}

/// One short look at one supported port: open, validate read-only, read mode, leave open
/// so the next poll can use a single tiny query without reconnecting Bluetooth.
fn open_session() -> std::result::Result<(Session, AncMode), AncError> {
    let ports = find_ports();
    let mut last = AncError::NotConnected;
    for info in ports {
        let Some(mut port) = Port::open(&info.port) else {
            last = AncError::NotConnected;
            continue;
        };
        match validate(&mut port) {
            Ok(mode) => return Ok((Session { info, port }, mode)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Updates the state from the open monitoring connection, or reopens it after a failure.
fn poll_session(session: &mut Option<Session>, state: &mut State, failures: &mut u32, monitor: Monitor) -> Duration {
    if session.is_none() {
        match open_session() {
            Ok((s, mode)) => {
                *state = State { device: s.info.name.clone(), supported: true, mode: Some(mode), busy: false, error: None };
                *session = Some(s);
                *failures = 0;
                monitor.interval()
            }
            Err(e) => {
                *failures += 1;
                if *state != State::default() {
                    *state = State { device: state.device.clone(), supported: false, mode: None, busy: false, error: None };
                }
                if *failures >= 2 {
                    state.error = Some(e);
                    if monitor.fast {
                        Duration::from_millis(1200)
                    } else if monitor.slow {
                        Duration::from_millis(5000)
                    } else {
                        Duration::from_millis(4000)
                    }
                } else {
                    Duration::from_millis(500)
                }
            }
        }
    } else {
        let mut s = session.take().unwrap();
        match read_mode(&mut s.port) {
            Ok(mode) => {
                let next = State { device: s.info.name.clone(), supported: true, mode: Some(mode), busy: false, error: None };
                if *state != next {
                    *state = next;
                }
                *failures = 0;
                *session = Some(s);
                monitor.interval()
            }
            Err(e) => {
                *failures += 1;
                if *failures >= 2 {
                    *state = State { device: s.info.name, supported: false, mode: None, busy: false, error: Some(e) };
                    if monitor.fast {
                        Duration::from_millis(800)
                    } else if monitor.slow {
                        Duration::from_millis(5000)
                    } else {
                        Duration::from_millis(2200)
                    }
                } else {
                    Duration::from_millis(500)
                }
            }
        }
    }
}

fn set_mode(previous: &State, requested: AncMode) -> State {
    let ports = find_ports();
    let mut last = AncError::NotConnected;
    let mut device = previous.device.clone();
    for info in &ports {
        device = info.name.clone();
        let Some(mut port) = Port::open(&info.port) else {
            last = AncError::NotConnected;
            continue;
        };
        let current = match validate(&mut port) {
            Ok(mode) => mode,
            Err(e) => {
                last = e;
                continue;
            }
        };
        let reply = match port.request(0x0404, &[0x01, 0x01, requested.value()], QUERY_TIMEOUT) {
            Ok(reply) => reply,
            Err(e) => {
                return State { device: info.name.clone(), supported: true, mode: Some(current), busy: false, error: Some(e) };
            }
        };
        if let Err(e) = parse_set_reply(&reply) {
            return State { device: info.name.clone(), supported: true, mode: Some(current), busy: false, error: Some(e) };
        }
        std::thread::sleep(READBACK_DELAY);
        let (mode, error) = match read_mode(&mut port) {
            Ok(actual) if actual == requested => (Some(actual), None),
            Ok(actual) => (Some(actual), Some(AncError::Refused)),
            Err(e) => (Some(current), Some(e)),
        };
        return State { device: info.name.clone(), supported: true, mode, busy: false, error };
    }
    State {
        device,
        supported: false,
        mode: None,
        busy: false,
        error: if ports.is_empty() { None } else { Some(last) },
    }
}

/// Runs the connection-driven headphone worker.
///
/// The shell wakes it with `Monitor` whenever the active audio endpoints, screen, game mode or
/// Sound panel change. While the earbuds are disconnected or invisible (screen off, game mode)
/// it blocks in `recv` with no timer, no open COM port and no Bluetooth traffic. While connected
/// and visible it keeps one open SPP session and polls the current ANC mode at a low rate, so a
/// mode changed by the earbuds' own touch controls also shows up in the pill. Opening the Sound
/// panel shortens the interval; battery saver lengthens it.
pub fn start(post: Post<State>) -> Sender<Cmd> {
    let (tx, rx) = channel();
    crate::util::thread("headphones", move || {
        let mut state = State::default();
        let mut last = State::default();
        let mut monitor = Monitor::default();
        let mut session: Option<Session> = None;
        let mut next_poll = Instant::now();
        let mut failures = 0u32;
        loop {
            let polling = monitor.connected && monitor.active;
            let event = if !polling {
                match rx.recv() {
                    Ok(cmd) => Event::Cmd(cmd),
                    Err(_) => break,
                }
            } else {
                let wait = next_poll.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    match rx.try_recv() {
                        Ok(cmd) => Event::Cmd(cmd),
                        Err(std::sync::mpsc::TryRecvError::Empty) => Event::Poll,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    }
                } else {
                    match rx.recv_timeout(wait) {
                        Ok(cmd) => Event::Cmd(cmd),
                        Err(RecvTimeoutError::Timeout) => Event::Poll,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            };
            match event {
                Event::Cmd(Cmd::Monitor(m)) => {
                    let was_polling = monitor.connected && monitor.active;
                    let faster = m.fast && !monitor.fast;
                    monitor = m;
                    if !monitor.connected {
                        session = None;
                        failures = 0;
                        state = State::default();
                        next_poll = Instant::now();
                    } else if !monitor.active {
                        session = None;
                        failures = 0;
                        next_poll = Instant::now();
                    } else if !was_polling || faster || session.is_none() {
                        next_poll = Instant::now();
                    }
                }
                Event::Cmd(Cmd::Refresh) => {
                    if monitor.connected && monitor.active {
                        session = None;
                        failures = 0;
                        next_poll = Instant::now() + poll_session(&mut session, &mut state, &mut failures, monitor);
                    }
                }
                Event::Cmd(Cmd::Set(mode)) => {
                    if monitor.connected && monitor.active {
                        state.busy = true;
                        state.error = None;
                        if state != last {
                            last = state.clone();
                            post(state.clone());
                        }
                        session = None;
                        failures = 0;
                        state = set_mode(&state, mode);
                        next_poll = Instant::now();
                    } else {
                        if !monitor.connected {
                            state = State::default();
                        } else {
                            state.busy = false;
                        }
                    }
                }
                Event::Poll => {
                    if !monitor.connected || !monitor.active {
                        continue;
                    }
                    next_poll = Instant::now() + poll_session(&mut session, &mut state, &mut failures, monitor);
                }
            }
            if state != last {
                last = state.clone();
                post(state.clone());
            }
        }
    });
    tx
}

enum Event {
    Cmd(Cmd),
    Poll,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_anc_requests_as_opov1_frames() {
        let frame = encode_frame(0x010C, 0x00, &[0x01, 0x01]);
        assert_eq!(frame, vec![0xAA, 0x09, 0x00, 0x00, 0x0C, 0x01, 0x00, 0x02, 0x00, 0x01, 0x01]);
        let set = encode_frame(0x0404, 0x03, &[0x01, 0x01, 0x20]);
        assert_eq!(set, vec![0xAA, 0x0A, 0x00, 0x00, 0x04, 0x04, 0x03, 0x03, 0x00, 0x01, 0x01, 0x20]);
    }

    #[test]
    fn parses_probe_frames_and_skips_noise() {
        let mut buf = vec![0x12, 0x34, 0xAA, 0x10, 0x00, 0x00, 0x00, 0x81, 0x00, 0x09, 0x00, 0x00, 0xBF, 0x0F, 0x5A, 0xE6, 0x65, 0xDC, 0x40, 0x1C];
        let frame = parse_frame(&mut buf).unwrap();
        assert_eq!(frame.cmd, 0x8100);
        let caps = parse_capabilities(&frame.payload).unwrap();
        assert_eq!(caps & CAP_ANC, CAP_ANC);
        assert!(buf.is_empty());

        let product = Frame { cmd: 0x8103, payload: vec![0x00, 0x12, 0x68, 0x06] };
        assert_eq!(parse_product(&product.payload), Some(0x066812));
        assert!(SUPPORTED_PRODUCTS.contains(&0x066812));

        let anc = Frame { cmd: 0x810C, payload: vec![0x00, 0x01, 0x01, 0x20] };
        assert_eq!(parse_anc_reply(&anc.payload), Some(AncMode::Smart));
        assert_eq!(parse_set_reply(&[0x00]), Ok(()));
        assert_eq!(parse_set_reply(&[0x0E]), Err(AncError::NotInEar));
        assert_eq!(parse_set_reply(&[0x01]), Err(AncError::Refused));
    }

    #[test]
    fn anc_modes_round_trip_and_are_unique() {
        let mut values = std::collections::HashSet::new();
        for mode in AncMode::ALL {
            assert!(values.insert(mode.value()));
            assert_eq!(AncMode::from_value(mode.value()), Some(mode));
        }
        assert_eq!(AncMode::from_value(0x00), None);
        assert_eq!(AncMode::from_value(0x40), None);
        for value in [0x01, 0x02, 0x04, 0x08, 0x10, 0x20] {
            assert!(AncMode::from_value(value).is_some());
        }
    }

    #[test]
    fn instance_id_yields_uppercase_bluetooth_mac() {
        assert_eq!(mac_from_instance(r"7&ec5d22e&0&9CDEF0EE1FF1_C00000000").as_deref(), Some("9CDEF0EE1FF1"));
        assert_eq!(mac_from_instance(r"7&ec5d22e&0&000000000000_00000000").as_deref(), Some("000000000000"));
        assert_eq!(mac_from_instance(r"7&ec5d22e&0&nope_C00000000"), None);
    }

    #[test]
    fn only_realme_buds_air8_is_considered() {
        assert!(supported_name("realme Buds Air8"));
        assert!(supported_name("realme Buds Air8 Hands-Free"));
        assert!(supported_name("Headphones (realme Buds Air8)"));
        assert!(!supported_name("realme Buds Air7"));
        assert!(!supported_name("Some other headset"));
    }

    #[test]
    fn monitoring_pauses_on_battery_and_speeds_up_for_the_sound_panel() {
        let normal = Monitor { connected: true, active: true, fast: false, slow: false }.interval();
        let fast = Monitor { connected: true, active: true, fast: true, slow: false }.interval();
        let slow = Monitor { connected: true, active: true, fast: false, slow: true }.interval();
        assert!(fast < normal, "{fast:?} {normal:?}");
        assert!(normal < slow, "{normal:?} {slow:?}");
    }

    #[test]
    #[ignore]
    fn probe_realme_read_only() {
        let ports = find_ports();
        println!("ports: {ports:?}");
        for info in &ports {
            let Some(mut port) = Port::open(&info.port) else {
                println!("{}: cannot open {}", info.name, info.port);
                continue;
            };
            let caps = port.request(0x0100, &[], QUERY_TIMEOUT);
            let product = port.request(0x0103, &[], QUERY_TIMEOUT);
            let anc = port.request(0x010C, &[0x01, 0x01], QUERY_TIMEOUT);
            println!("{} ({}): caps={:?} product={:?} anc={:?}", info.name, info.port, caps, product, anc);
            if let Ok(p) = &product {
                println!("  product parsed = {:?}", parse_product(p).map(|v| format!("{v:#08x}")));
            }
            if let Ok(p) = &caps {
                println!("  caps parsed = {:?}", parse_capabilities(p).map(|v| format!("{v:#018x}")));
            }
            if let Ok(p) = &anc {
                println!("  mode parsed = {:?}", parse_anc_reply(p));
            }
        }
    }
}
