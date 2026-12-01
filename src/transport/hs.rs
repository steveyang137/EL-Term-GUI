//! Linux HS_R3 discovery is read-only. Only connect() claims an interface.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs,
    path::Path,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};

use super::{DeviceInfo, Transport, TransportConfig, TransportEvent};
use crate::protocol::hs::PACKET;

const PRODUCT: &str = "EL-Term HS R3";
const SYSFS: &str = "/sys/bus/usb/devices";

struct Board {
    serial: String,
    bus: u8,
    address: u8,
}

fn discover(root: &Path) -> Result<Vec<Board>, String> {
    let mut boards = Vec::new();
    for entry in fs::read_dir(root).map_err(|err| format!("USB discovery: {err}"))? {
        let path = entry.map_err(|err| err.to_string())?.path();
        let attr = |key| {
            fs::read_to_string(path.join(key))
                .ok()
                .map(|s| s.strip_suffix('\n').unwrap_or(&s).to_owned())
        };
        if attr("idVendor").as_deref() != Some("0403")
            || attr("idProduct").as_deref() != Some("6014")
            || attr("product").as_deref() != Some(PRODUCT)
        {
            continue;
        }
        let Some(serial) = attr("serial").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let location = |key| {
            attr(key)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("unreadable {key} for {serial}"))
        };
        boards.push(Board {
            bus: location("busnum")?,
            address: location("devnum")?,
            serial,
        });
    }
    boards.sort_by(|a, b| a.serial.cmp(&b.serial));
    Ok(boards)
}

fn select<'a>(boards: &'a [Board], serial: &str) -> Result<&'a Board, String> {
    let mut matches = boards.iter().filter(|b| b.serial == serial);
    let board = matches
        .next()
        .ok_or_else(|| format!("no {PRODUCT} with serial {serial:?}"))?;
    if matches.next().is_some() {
        return Err(format!(
            "duplicate EEPROM serial {serial:?} on {PRODUCT} boards"
        ));
    }
    Ok(board)
}

pub fn devices() -> Result<Vec<DeviceInfo>, String> {
    Ok(discover(Path::new(SYSFS))?
        .into_iter()
        .map(|b| DeviceInfo {
            description: format!("{PRODUCT} (USB {:03}/{:03})", b.bus, b.address),
            address: b.serial,
        })
        .collect())
}

// The native handle and context are owned by one thread from open to close.
#[repr(C)]
pub struct Usb {
    context: *mut c_void,
    handle: *mut c_void,
}

unsafe extern "C" {
    fn elhs_open(
        bus: u8,
        address: u8,
        serial: *const u16,
        len: usize,
        out: *mut Usb,
    ) -> *const c_char;
    fn elhs_close(conn: *mut Usb);
    fn libusb_bulk_transfer(
        handle: *mut c_void,
        ep: u8,
        data: *mut u8,
        len: c_int,
        transferred: *mut c_int,
        timeout_ms: u32,
    ) -> c_int;
    fn libusb_error_name(code: c_int) -> *const c_char;
}

impl Usb {
    pub fn open(serial: &str) -> Result<Self, String> {
        let boards = discover(Path::new(SYSFS))?;
        let board = select(&boards, serial)?;
        let units: Vec<_> = serial.encode_utf16().collect();
        // The C shim cleans up failed opens. Construct the owning Usb only on success.
        let mut raw = std::mem::ManuallyDrop::new(Self {
            context: ptr::null_mut(),
            handle: ptr::null_mut(),
        });
        let error = unsafe {
            elhs_open(
                board.bus,
                board.address,
                units.as_ptr(),
                units.len(),
                &mut *raw,
            )
        };
        if !error.is_null() {
            return Err(format!(
                "opening {PRODUCT} {serial:?}: {}",
                unsafe { CStr::from_ptr(error) }.to_string_lossy()
            ));
        }
        Ok(std::mem::ManuallyDrop::into_inner(raw))
    }

    pub fn write_packet(
        &mut self,
        packet: &mut [u8],
        cancelled: &AtomicBool,
    ) -> Result<bool, String> {
        if packet.len() != PACKET {
            return Err("expected a complete ELH3 packet".into());
        }
        write_all(packet, cancelled, |bytes| {
            let mut transferred = 0;
            // A whole frame normally takes one bulk call (many USB packets).
            let rc = unsafe {
                libusb_bulk_transfer(
                    self.handle,
                    0x02,
                    bytes.as_mut_ptr(),
                    bytes.len() as c_int,
                    &mut transferred,
                    100,
                )
            };
            match rc {
                0 if transferred == 0 => Err("zero-length USB bulk write".into()),
                0 | -7 /* LIBUSB_ERROR_TIMEOUT */ => Ok(transferred as usize),
                _ => Err(format!("USB bulk OUT: {}", unsafe { CStr::from_ptr(libusb_error_name(rc)) }.to_string_lossy())),
            }
        })
    }
}

impl Drop for Usb {
    fn drop(&mut self) {
        unsafe { elhs_close(self) };
    }
}

fn write_all(
    mut bytes: &mut [u8],
    cancelled: &AtomicBool,
    mut write: impl FnMut(&mut [u8]) -> Result<usize, String>,
) -> Result<bool, String> {
    while !bytes.is_empty() {
        if cancelled.load(Ordering::Acquire) {
            return Ok(false);
        }
        let count = write(bytes)?;
        bytes = bytes
            .get_mut(count..)
            .ok_or("invalid libusb transfer count")?;
    }
    Ok(true)
}

enum Command {
    Refresh,
    Connect(String),
    Wake,
    Write(Vec<u8>),
}

pub struct BulkTransport {
    commands: SyncSender<Command>,
    events: Receiver<TransportEvent>,
    cancelled: Arc<AtomicBool>,
}

impl Default for BulkTransport {
    fn default() -> Self {
        let (commands, rx) = mpsc::sync_channel(2);
        let (tx, events) = mpsc::sync_channel(4);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        thread::Builder::new()
            .name("elterm-hs-r3".into())
            .spawn(move || {
                let mut session: Option<(Usb, String)> = None;
                for command in rx {
                    if stop.load(Ordering::Acquire)
                        && let Some((_, serial)) = session.take()
                        && tx.send(TransportEvent::Disconnected(serial)).is_err()
                    {
                        break;
                    }
                    let event = match command {
                        Command::Refresh => devices()
                            .map(TransportEvent::Devices)
                            .unwrap_or_else(TransportEvent::Error),
                        Command::Connect(serial) => match Usb::open(&serial) {
                            Ok(usb) => {
                                session = Some((usb, serial.clone()));
                                TransportEvent::Connected(serial)
                            }
                            Err(e) => TransportEvent::ConnectFailed(e),
                        },
                        Command::Wake => continue,
                        Command::Write(mut bytes) => {
                            let Some((usb, _)) = &mut session else {
                                continue;
                            };
                            match usb.write_packet(&mut bytes, &stop) {
                                Ok(true) => TransportEvent::Sent(bytes.len()),
                                Ok(false) => continue,
                                Err(error) => {
                                    let (_, serial) = session.take().unwrap();
                                    let _ = tx.send(TransportEvent::Error(error));
                                    TransportEvent::Disconnected(serial)
                                }
                            }
                        }
                    };
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            })
            .expect("failed to spawn HS_R3 worker");
        Self {
            commands,
            events,
            cancelled,
        }
    }
}

impl BulkTransport {
    fn command(&self, cmd: Command) -> Result<(), String> {
        self.commands
            .try_send(cmd)
            .map_err(|error| format!("HS_R3 worker: {error}"))
    }
}

impl Transport for BulkTransport {
    fn refresh_devices(&self) -> Result<(), String> {
        self.command(Command::Refresh)
    }
    fn connect(&self, config: TransportConfig) -> Result<(), String> {
        self.cancelled.store(false, Ordering::Release);
        self.command(Command::Connect(config.address))
    }
    fn disconnect(&self) -> Result<(), String> {
        self.cancelled.store(true, Ordering::Release);
        // A full mailbox already guarantees a wake. Cancellation must also
        // interrupt a backpressured write when refresh requests are queued.
        match self.commands.try_send(Command::Wake) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => Err("HS_R3 worker stopped".into()),
        }
    }
    fn send(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.command(Command::Write(bytes))
    }
    fn poll(&mut self) -> Vec<TransportEvent> {
        self.events.try_iter().collect()
    }
}

impl Drop for BulkTransport {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_serial_must_be_unique() {
        let board = |serial: &str| Board {
            serial: serial.into(),
            bus: 1,
            address: 2,
        };
        let boards = [board("A"), board("A"), board("B")];
        assert!(select(&boards, "A").is_err());
        assert!(select(&boards, "b").is_err());
        assert_eq!(select(&boards, "B").unwrap().serial, "B");
    }

    #[test]
    fn discovery_requires_the_exact_eeprom_identity() {
        let root = std::env::temp_dir().join(format!("elterm-discovery-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (i, (vid, pid, product, serial)) in [
            ("0403", "6014", PRODUCT, "valid"),
            ("0403", "6014", "FT232H", "generic"),
            ("0403", "6014", "EL-Term HS R3 ", "trailing"),
            ("0403", "6014", PRODUCT, ""),
            ("0403", "6010", PRODUCT, "other-chip"),
            ("1234", "6014", PRODUCT, "other-vendor"),
        ]
        .into_iter()
        .enumerate()
        {
            let path = root.join(i.to_string());
            fs::create_dir(&path).unwrap();
            for (key, value) in [
                ("idVendor", vid),
                ("idProduct", pid),
                ("product", product),
                ("serial", serial),
                ("busnum", "1"),
                ("devnum", "2"),
            ] {
                fs::write(path.join(key), format!("{value}\n")).unwrap();
            }
        }
        let boards = discover(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].serial, "valid");
    }

    #[test]
    fn partial_writes_resume_at_first_unsent_byte() {
        let mut input = [1, 2, 3, 4, 5];
        let mut sent = vec![];
        let mut counts = [2, 0, 1, 2].into_iter();
        assert!(
            write_all(&mut input, &AtomicBool::new(false), |bytes| {
                let n = counts.next().unwrap();
                sent.extend_from_slice(&bytes[..n]);
                Ok(n)
            })
            .unwrap()
        );
        assert_eq!(sent, input);
    }
}
