//! What is left in the batteries of wireless devices: what they answer, what is remembered while they sleep,
//! and when one is worth a word.
//!
//! The two protocols were worked out by others; this follows the drivers of BatteryHub
//! (<https://github.com/krisgfx9/Wireless-Device-Battery-Monitor>, GPL-3.0) and the sources they name.
use std::collections::{BTreeMap, HashMap, HashSet};

/// At or below this a device is low.
pub const LOW: u8 = 20;
/// It has to get above this before it is called low again.
const BACK: u8 = 30;
/// How long the last number of a sleeping device is still worth showing, in seconds.
const KEPT: i64 = 30 * 60;
/// How many fit beside the volume.
const ON_BAR: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Mouse,
    Keyboard,
    Headphones,
    Controller,
    #[default]
    Other,
}

impl Kind {
    /// From what Windows files a Bluetooth device under, such as `Input.Mouse`, or else from its name.
    pub fn guess(categories: &[String], name: &str) -> Kind {
        let of = |s: &str| {
            let s = s.to_lowercase();
            let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
            if has(&["mouse"]) {
                Some(Kind::Mouse)
            } else if has(&["keyboard"]) {
                Some(Kind::Keyboard)
            } else if has(&["headphone", "headset", "earbud", "buds", "airpods"]) {
                Some(Kind::Headphones)
            } else if has(&["gamepad", "gaming", "controller", "joystick"]) {
                Some(Kind::Controller)
            } else {
                None
            }
        };
        categories.iter().find_map(|c| of(c)).or_else(|| of(name)).unwrap_or_default()
    }
}

/// What came of asking a device once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Level {
        percent: u8,
        charging: bool,
    },
    /// Its receiver is there, but the device says nothing.
    Silent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    /// The same for a device on its receiver and on its cable.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub answer: Answer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub percent: u8,
    pub charging: bool,
    /// The number is the last one known.
    pub asleep: bool,
}
impl Device {
    pub fn low(&self) -> bool {
        self.percent <= LOW && !self.charging
    }
}

/// Devices sleep after seconds, so the last answer is kept for a while.
#[derive(Default)]
pub struct Memory(HashMap<String, (Device, i64)>);

impl Memory {
    /// What to show after a look at `now`. A device that is not among the readings is gone.
    pub fn update(&mut self, readings: Vec<Reading>, now: i64) -> Vec<Device> {
        self.0.retain(|id, (_, at)| now - *at < KEPT && readings.iter().any(|r| r.id == *id));
        for (d, _) in self.0.values_mut() {
            (d.asleep, d.charging) = (true, false);
        }
        for r in readings {
            let Answer::Level { percent, charging } = r.answer else { continue };
            // On its cable and its receiver at once: the cable knows that it is charging.
            if self.0.get(&r.id).is_some_and(|(d, _)| !d.asleep && d.charging) {
                continue;
            }
            self.0.insert(r.id.clone(), (Device { id: r.id, name: r.name, kind: r.kind, percent, charging, asleep: false }, now));
        }
        let mut all: Vec<_> = self.0.values().map(|(d, _)| d.clone()).collect();
        all.sort_by(|a, b| (a.percent, &a.name, &a.id).cmp(&(b.percent, &b.name, &b.id)));
        all
    }
}

/// The ones with a ring on the bar: those that need it first.
pub fn on_bar(devices: &[Device]) -> &[Device] {
    &devices[..devices.len().min(ON_BAR)]
}

/// Every device there is a switch for, by id with its name: those that were met, even asleep, and those that were switched off.
pub fn known(met: &BTreeMap<String, String>, off: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut all: Vec<_> = off.iter().chain(met).collect::<BTreeMap<_, _>>().into_iter().map(|(id, name)| (id.clone(), name.clone())).collect();
    all.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
    all
}

/// The devices that have just become low, without those that are `off`. `told` remembers which ones were mentioned.
pub fn running_low(told: &mut HashSet<String>, devices: &[Device], off: &BTreeMap<String, String>) -> Vec<Device> {
    let mut news = vec![];
    for d in devices.iter().filter(|d| !d.asleep && !off.contains_key(&d.id)) {
        if d.charging || d.percent > BACK {
            told.remove(&d.id);
        } else if d.low() && told.insert(d.id.clone()) {
            news.push(d.clone());
        }
    }
    news
}

/// Mice on receivers by Compx, such as the VXE Dragonfly R1: 17 bytes, the last one a check sum.
pub mod compx {
    use super::Answer;
    pub const ONLINE: u8 = 3;
    pub const BATTERY: u8 = 4;

    fn sum(b: &[u8]) -> u8 {
        b[..16].iter().fold(0x55, |s: u8, x| s.wrapping_sub(*x))
    }
    pub fn ask(what: u8) -> [u8; 17] {
        let mut b = [0; 17];
        (b[0], b[1]) = (8, what);
        b[16] = sum(&b);
        b
    }
    pub fn answers(what: u8, r: &[u8]) -> bool {
        r.len() >= 17 && r[0] == 8 && r[1] == what && r[16] == sum(r)
    }
    pub fn online(r: &[u8]) -> bool {
        answers(ONLINE, r) && r[6] != 0
    }
    pub fn battery(r: &[u8]) -> Option<Answer> {
        (answers(BATTERY, r) && r[6] <= 100).then(|| Answer::Level { percent: r[6], charging: r[7] != 0 })
    }
}

/// The 8BitDo Ultimate 2, by the channel its own program uses.
pub mod ultimate2 {
    use super::Answer;
    pub const INFO: &[u8] = &[0x81, 4, 0, 1];
    pub const LINK: &[u8] = &[0x81, 4, 0x20, 1];
    pub const BATTERY: &[u8] = &[0x81, 4, 0x21, 1, 0, 0, 6];

    pub fn answers(ask: &[u8], r: &[u8]) -> bool {
        r.len() >= 19 && r[..2] == [2, 4] && r[4..6] == ask[2..4]
    }
    /// Is this the controller itself, on a cable, and not its receiver?
    pub fn wired(r: &[u8]) -> bool {
        answers(INFO, r) && r.len() >= 24 && !matches!(u16::from_le_bytes([r[22], r[23]]), 0x6013 | 0x3109)
    }
    pub fn linked(r: &[u8]) -> bool {
        answers(LINK, r) && r[18] != 0
    }
    pub fn battery(r: &[u8], wired: bool) -> Option<Answer> {
        // 0 is what it says while it does not know.
        let percent = if answers(BATTERY, r) { r[18] & 0x7f } else { 0 };
        (1..=100).contains(&percent).then(|| Answer::Level { percent, charging: wired || r[18] & 0x80 != 0 && percent < 100 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(id: &str, answer: Answer) -> Reading {
        Reading { id: id.into(), name: id.into(), kind: Kind::Mouse, answer }
    }
    fn level(percent: u8, charging: bool) -> Answer {
        Answer::Level { percent, charging }
    }

    #[test]
    fn a_sleeping_device_keeps_its_number_for_a_while() {
        let mut m = Memory::default();
        assert!(m.update(vec![reading("a", Answer::Silent)], 0).is_empty(), "nothing is known yet");
        assert!(!m.update(vec![reading("a", level(60, true))], 60)[0].asleep);
        let now = m.update(vec![reading("a", Answer::Silent)], 120);
        assert_eq!((now[0].percent, now[0].asleep, now[0].charging), (60, true, false));
        assert!(m.update(vec![reading("a", Answer::Silent)], 60 + KEPT).is_empty());
        // Unplugged is gone at once.
        m.update(vec![reading("a", level(60, false))], 5000);
        assert!(m.update(vec![], 5001).is_empty());
    }
    #[test]
    fn cable_and_receiver_are_one_device() {
        for silent_first in [true, false] {
            let mut two = vec![reading("a", Answer::Silent), reading("a", level(40, true))];
            if !silent_first {
                two.reverse();
            }
            let now = Memory::default().update(two, 0);
            assert_eq!((now.len(), now[0].percent, now[0].charging, now[0].asleep), (1, 40, true, false));
        }
        let now = Memory::default().update(vec![reading("a", level(40, true)), reading("a", level(39, false))], 0);
        assert!(now[0].charging);
        // Taken off the cable, it no longer charges.
        let mut m = Memory::default();
        m.update(vec![reading("a", level(40, true))], 0);
        assert!(!m.update(vec![reading("a", level(41, false))], 60)[0].charging);
    }
    #[test]
    fn the_emptiest_are_on_the_bar() {
        let now = Memory::default().update(vec![reading("a", level(90, false)), reading("b", level(15, false)), reading("c", level(50, false))], 0);
        assert_eq!(on_bar(&now).iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        assert!(on_bar(&[]).is_empty());
    }
    #[test]
    fn low_is_said_once() {
        let mut told = HashSet::new();
        let mut look = |percent, charging, asleep| {
            let d = Device { id: "a".into(), name: "a".into(), kind: Kind::Mouse, percent, charging, asleep };
            running_low(&mut told, &[d], &Default::default()).len()
        };
        assert_eq!(look(21, false, false), 0);
        assert_eq!(look(20, false, true), 0, "an old number is no news");
        assert_eq!(look(20, false, false), 1);
        assert_eq!(look(19, false, false), 0);
        // A reading that wavers is not said again, a charge in between is.
        assert_eq!(look(25, false, false), 0);
        assert_eq!(look(20, false, false), 0);
        assert_eq!(look(20, true, false), 0);
        assert_eq!(look(20, false, false), 1);
    }
    #[test]
    fn each_device_can_be_kept_quiet() {
        let map = |all: &[(&str, &str)]| all.iter().map(|x| (x.0.to_string(), x.1.to_string())).collect::<BTreeMap<_, _>>();
        let now = Memory::default().update(vec![reading("a", level(9, false)), reading("b", level(8, false))], 0);
        let mut told = HashSet::new();
        assert_eq!(running_low(&mut told, &now, &map(&[("a", "A")])).iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["b"]);
        // Switched on again, it is said after all.
        assert_eq!(running_low(&mut told, &now, &map(&[])).iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["a"]);
        // One that is away keeps its switch, and one that is here has it once, under the name it has now.
        assert_eq!(known(&map(&[("1", "Mouse"), ("2", "Buds")]), &map(&[("1", "Old"), ("3", "Pad")])), [("2", "Buds"), ("1", "Mouse"), ("3", "Pad")].map(|x| (x.0.to_string(), x.1.to_string())));
    }
    #[test]
    fn compx_frames() {
        assert_eq!(compx::ask(compx::BATTERY), [8, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49]);
        let mut r = compx::ask(compx::BATTERY);
        (r[6], r[7]) = (84, 1);
        assert_eq!(compx::battery(&r), None, "the sum is wrong");
        r[16] = r[16].wrapping_sub(85);
        assert_eq!(compx::battery(&r), Some(level(84, true)));
        assert!(!compx::online(&r));
        assert_eq!(compx::battery(&r[..9]), None);
    }
    #[test]
    fn ultimate2_frames() {
        let mut r = [0u8; 64];
        (r[0], r[1], r[4], r[5], r[18]) = (2, 4, 0x21, 1, 0x80 | 32);
        assert_eq!(ultimate2::battery(&r, false), Some(level(32, true)));
        r[18] = 32;
        assert_eq!(ultimate2::battery(&r, false), Some(level(32, false)));
        assert_eq!(ultimate2::battery(&r, true), Some(level(32, true)));
        r[18] = 0;
        assert_eq!(ultimate2::battery(&r, true), None);
        assert!(!ultimate2::linked(&r) && !ultimate2::wired(&r));
        (r[4], r[22], r[23]) = (0, 0x13, 0x60);
        assert!(!ultimate2::wired(&r));
        r[22] = 0x12;
        assert!(ultimate2::wired(&r) && !ultimate2::wired(&r[..20]));
    }
    #[test]
    fn kinds() {
        let guess = |c: &str, n: &str| Kind::guess(&[c.to_string()], n);
        assert_eq!(guess("Input.Mouse", "Keyboard K380"), Kind::Mouse);
        assert_eq!(guess("Communication.Headset.Bluetooth", "X"), Kind::Headphones);
        assert_eq!(guess("", "Xbox Wireless Controller"), Kind::Controller);
        assert_eq!(guess("", "Thing"), Kind::Other);
    }
}
