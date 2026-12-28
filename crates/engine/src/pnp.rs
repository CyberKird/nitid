//! What Windows' device manager knows about the capture card: whether it is there, switched off or without a driver, and
//! which audio device belongs to it. Only reads the configuration manager's records. No device is opened, so it is safe at
//! any time, also next to the Elgato driver.

use crate::util::{contains_ci, wide};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, PCWSTR};

/// Elgato's USB vendor number, as it stands in a device's id
const ELGATO: &str = "VID_0FD9";
/// Sound, video and game controllers (the HD60 S is there); Cameras; Imaging devices
const CLASSES: [&str; 3] = [
    "{4d36e96c-e325-11ce-bfc1-08002be10318}",
    "{ca3e7ab9-b4c3-4ae6-8251-579ef933890f}",
    "{6bdd1fc6-810f-11d0-bec7-08002be2092f}",
];
/// Names of capture cards, tried in this order (the saved name is "HD60" for the HD60 S; a Cam Link or any other card would
/// never match it). A device with none of these words (a webcam) is never taken for one.
const WORDS: [&str; 11] = [
    "cam link", "hd60", "game capture", "live gamer", "capture", "hdmi", "usb3", "usb 3", "video grabber", "avermedia", "magewell",
];

/// Which of the names is a capture card
pub fn guess_card(names: &[String]) -> Option<usize> {
    WORDS.iter().find_map(|w| names.iter().position(|n| contains_ci(n, w)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// Code 22: someone, or a program, switched it off
    Disabled,
    /// Code 28 or 1
    NoDriver,
    /// Code 14
    NeedsRestart,
    /// Another problem code of the Device Manager
    Failed(u32),
    /// Windows remembers it, but it is not connected
    Unplugged,
}

impl State {
    fn of(present: bool, code: u32) -> State {
        match (present, code) {
            (false, _) => State::Unplugged,
            (_, 0) => State::Working,
            (_, 22) => State::Disabled,
            (_, 1 | 28) => State::NoDriver,
            (_, 14) => State::NeedsRestart,
            (_, c) => State::Failed(c),
        }
    }
    /// What explains a missing picture best comes first
    fn rank(self) -> u32 {
        match self {
            State::Disabled => 0,
            State::NoDriver => 1,
            State::NeedsRestart => 2,
            State::Failed(_) => 3,
            State::Working => 4,
            State::Unplugged => 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Windows' id of it. Ends with its serial number: not for texts that leave the PC.
    pub id: String,
    pub name: String,
    pub state: State,
    pub driver: String,
}

impl Device {
    pub fn is_elgato(&self) -> bool {
        contains_ci(&self.id, ELGATO)
    }
}

fn property(node: u32, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    let (mut kind, mut size) = (DEVPROPTYPE::default(), 0);
    unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, None, &mut size, 0);
        let mut b = vec![0u8; size as usize];
        let r = CM_Get_DevNode_PropertyW(node, key, &mut kind, Some(b.as_mut_ptr()), &mut size, 0);
        (r == CR_SUCCESS && size > 0).then_some(b)
    }
}

fn string(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    crate::util::from_wide(&w)
}

fn text(node: u32, key: &DEVPROPKEY) -> Option<String> {
    property(node, key).map(|b| string(&b)).filter(|s| !s.is_empty())
}

/// Also for a device that is not connected now
fn locate(id: &str) -> Option<u32> {
    let mut node = 0;
    let r = unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(wide(id).as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) };
    (r == CR_SUCCESS).then_some(node)
}

/// The physical thing a device is part of: the same for the video and the sound of one card. None for what is built into
/// the PC, where everything has the same one.
fn container(node: u32) -> Option<GUID> {
    let b = property(node, &DEVPKEY_Device_ContainerId)?;
    let g = GUID {
        data1: u32::from_le_bytes(b.get(..4)?.try_into().ok()?),
        data2: u16::from_le_bytes(b.get(4..6)?.try_into().ok()?),
        data3: u16::from_le_bytes(b.get(6..8)?.try_into().ok()?),
        data4: b.get(8..16)?.try_into().ok()?,
    };
    let in_the_pc = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);
    (g != GUID::zeroed() && g != in_the_pc).then_some(g)
}

/// Of a video device, by its symbolic link
pub fn container_of_link(link: &str) -> Option<GUID> {
    let link = wide(link);
    let (mut kind, mut b) = (DEVPROPTYPE::default(), vec![0u8; 1024]);
    let mut size = b.len() as u32;
    let r = unsafe {
        CM_Get_Device_Interface_PropertyW(PCWSTR(link.as_ptr()), &DEVPKEY_Device_InstanceId, &mut kind, Some(b.as_mut_ptr()), &mut size, 0)
    };
    if r != CR_SUCCESS {
        return None;
    }
    container(locate(&string(&b))?)
}

/// Of an audio endpoint, by its id
pub fn container_of_endpoint(id: &str) -> Option<GUID> {
    container(locate(&format!(r"SWD\MMDEVAPI\{id}"))?)
}

fn ids(filter: &str, flags: u32) -> Vec<String> {
    let filter = wide(filter);
    let filter = PCWSTR(filter.as_ptr());
    unsafe {
        let mut n = 0;
        if CM_Get_Device_ID_List_SizeW(&mut n, filter, flags) != CR_SUCCESS || n == 0 {
            return Vec::new();
        }
        let mut b = vec![0u16; n as usize + 256]; // some room: a device may arrive in between
        if CM_Get_Device_ID_ListW(filter, &mut b, flags) != CR_SUCCESS {
            return Vec::new();
        }
        b.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

fn device(id: String) -> Option<Device> {
    let node = locate(&id)?;
    let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS::default(), CM_PROB::default());
    let present = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } == CR_SUCCESS;
    let code = if status.0 & DN_HAS_PROBLEM.0 != 0 { problem.0 } else { 0 };
    let state = State::of(present, code);
    // without a driver Windows has no name of its own for it, only the one the device gives
    let names = if state == State::NoDriver {
        [DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc]
    } else {
        [DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_BusReportedDeviceDesc]
    };
    let name = names.iter().find_map(|k| text(node, k)).unwrap_or_default();
    Some(Device { id, name, state, driver: text(node, &DEVPKEY_Device_DriverVersion).unwrap_or_default() })
}

/// Everything that could be a capture card: video and sound devices, connected or not, and USB devices without a driver
fn candidates() -> Vec<Device> {
    let mut all: Vec<Device> = CLASSES.iter().flat_map(|c| ids(c, CM_GETIDLIST_FILTER_CLASS)).filter_map(device).collect();
    let usb = ids("USB", CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT);
    all.extend(usb.into_iter().filter_map(device).filter(|d| d.state == State::NoDriver));
    all
}

/// The saved card, or whatever else looks like one, preferring what explains a missing picture
fn pick(all: Vec<Device>, saved: &str) -> Option<Device> {
    let is_card = |d: &Device| {
        let sound_only = contains_ci(&d.name, "audio") && !d.is_elgato();
        (d.is_elgato() || guess_card(std::slice::from_ref(&d.name)).is_some()) && !sound_only
    };
    let is_saved = |d: &Device| !saved.is_empty() && contains_ci(&d.name, saved);
    all.into_iter().filter(|d| is_saved(d) || is_card(d)).min_by_key(|d| (!is_saved(d), d.state.rank()))
}

pub fn find_card(saved: &str) -> Option<Device> {
    pick(candidates(), saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, name: &str, state: State) -> Device {
        Device { id: id.into(), name: name.into(), state, driver: String::new() }
    }

    #[test]
    fn cards() {
        let n = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(guess_card(&n(&["Integrated Webcam", "Cam Link 4K"])), Some(1));
        assert_eq!(guess_card(&n(&["USB Video", "Game Capture HD60 S", "Cam Link"])), Some(2));
        assert_eq!(guess_card(&n(&["Integrated Webcam"])), None);
    }

    #[test]
    fn states() {
        let of = State::of;
        assert_eq!([of(true, 0), of(true, 22), of(true, 28)], [State::Working, State::Disabled, State::NoDriver]);
        assert_eq!([of(false, 0), of(false, 22), of(true, 43)], [State::Unplugged, State::Unplugged, State::Failed(43)]);
    }

    #[test]
    fn finds_the_card_that_explains_it() {
        let webcam = dev("USB\\VID_046D", "Webcam", State::Working);
        let hdmi = dev("HDAUDIO\\X", "HDMI Audio", State::Disabled);
        let hd60 = dev("USB\\VID_0FD9&PID_0076\\1", "Game Capture HD60 S", State::Disabled);
        let old = dev("USB\\VID_0FD9&PID_0076\\2", "Game Capture HD60 S", State::Unplugged);
        let other = dev("USB\\VID_1", "Live Gamer", State::Working);
        let bare = dev("USB\\VID_0FD9&PID_0099\\3", "4K X", State::NoDriver);
        let id = |l: &[&Device], saved| pick(l.iter().map(|d| (*d).clone()).collect(), saved).map(|d| d.id);
        assert_eq!(id(&[&webcam, &hdmi], "HD60"), None);
        assert_eq!(id(&[&webcam, &old, &hd60, &other], "HD60"), Some(hd60.id.clone()));
        assert_eq!(id(&[&other, &bare], "HD60"), Some(bare.id.clone()));
        assert_eq!(id(&[&other, &old], "HD60"), Some(old.id.clone()), "the saved one first");
        assert_eq!(id(&[&webcam], "Webcam"), Some(webcam.id.clone()));
    }

    /// Only looks: nothing is opened or changed, whatever this PC has
    #[test]
    fn reads_this_pc() {
        let all = candidates();
        assert!(all.iter().all(|d| !d.id.is_empty()));
        for d in all.iter().filter(|d| d.is_elgato()) {
            let own = locate(&d.id).and_then(container);
            println!("{} {:?} {}", d.name, d.state, d.driver);
            // the same card by way of its video interface and of its audio endpoint
            for link in links(&d.id) {
                assert_eq!(container_of_link(&link), own);
            }
            let sound = ids("SWD", CM_GETIDLIST_FILTER_ENUMERATOR).into_iter().filter_map(|id| Some(id.strip_prefix("SWD\\MMDEVAPI\\")?.to_string()));
            println!("  {} video interfaces, {} audio endpoints", links(&d.id).len(), sound.filter(|e| own.is_some() && container_of_endpoint(e) == own).count());
        }
    }

    fn links(id: &str) -> Vec<String> {
        let (capture, id, mut b) = (GUID::from_u128(0x65e8773d_8f56_11d0_a3b9_00a0c9223196), wide(id), vec![0u16; 4096]);
        let r = unsafe { CM_Get_Device_Interface_ListW(&capture, PCWSTR(id.as_ptr()), &mut b, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) };
        assert!(r == CR_SUCCESS);
        b.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}
