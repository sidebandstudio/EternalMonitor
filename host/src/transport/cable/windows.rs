//! What Windows knows of the iPad on the cable, and how its interface is
//! opened. Reads the registry and changes nothing in it.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io;
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;
use tracing::{info, warn};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Device_Interface_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_PropertyW, CM_Get_Parent,
    CM_Locate_DevNodeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_InstanceId, DEVPKEY_Device_LastArrivalDate, DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, FILETIME, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

use super::mux::Pipe;
use super::way::Plugged;
use super::{store, undocumented, Install, OpenPipe, Pc};
use crate::transport::apple_usb::{self, apple_mobile_product, IPAD_PRODUCT};

/// How many writes are on their way to the iPad at once: two packets and what
/// ends them. With only one packet the cable stands still before the next.
const ON_THE_WAY: usize = 4;

fn error(error: windows::core::Error) -> io::Error {
    // The Win32 code, so the log says "Access is denied. (os error 5)".
    let code = error.code().0 as u32;
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error.to_string())
    }
}

fn split(list: &[u16]) -> Vec<String> {
    let parts = list.split(|&unit| unit == 0);
    parts
        .filter(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// The paths of the interfaces apps are reached through, one for each
/// iPhone or iPad that shows it.
fn interfaces() -> Vec<String> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let guid = &undocumented::INTERFACE;
    let mut size = 0;
    unsafe {
        let found = CM_Get_Device_Interface_List_SizeW(&mut size, guid, PCWSTR::null(), flags);
        if found != CR_SUCCESS || size <= 1 {
            return Vec::new();
        }
        // It may grow before the read.
        let mut list = vec![0; size as usize + 1024];
        let found = CM_Get_Device_Interface_ListW(guid, PCWSTR::null(), &mut list, flags);
        if found != CR_SUCCESS {
            return Vec::new();
        }
        split(&list)
    }
}

fn node(id: &str) -> Option<u32> {
    let (mut node, id) = (0, HSTRING::from(id));
    let found =
        unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    (found == CR_SUCCESS).then_some(node)
}

/// The iPad an interface belongs to, by its name in Windows.
fn owner(interface: &str) -> Option<String> {
    let path = HSTRING::from(interface);
    let (mut kind, mut text, mut size) = (DEVPROPTYPE::default(), [0u16; 256], 512);
    let mut parent = 0;
    unsafe {
        let asked = CM_Get_Device_Interface_PropertyW(
            &path,
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            Some(text.as_mut_ptr().cast()),
            &mut size,
            0,
        );
        if asked != CR_SUCCESS {
            return None;
        }
        let part = node(split(&text).first()?)?;
        if CM_Get_Parent(&mut parent, part, 0) != CR_SUCCESS {
            return None;
        }
        let mut id = [0u16; 256];
        (CM_Get_Device_IDW(parent, &mut id, 0) == CR_SUCCESS)
            .then(|| split(&id).into_iter().next())
            .flatten()
    }
}

/// Since the iPad arrived.
fn arrived(id: &str) -> Option<Duration> {
    let (mut kind, mut time) = (DEVPROPTYPE::default(), FILETIME::default());
    let mut size = std::mem::size_of::<FILETIME>() as u32;
    let asked = unsafe {
        CM_Get_DevNode_PropertyW(
            node(id)?,
            &DEVPKEY_Device_LastArrivalDate,
            &mut kind,
            Some(std::ptr::from_mut(&mut time).cast()),
            &mut size,
            0,
        )
    };
    if asked != CR_SUCCESS {
        return None;
    }
    // In units of 100 ns since 1601.
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    let since_1970 = ticks.checked_sub(116_444_736_000_000_000)?;
    let at = SystemTime::UNIX_EPOCH + Duration::from_nanos(since_1970.checked_mul(100)?);
    SystemTime::now().duration_since(at).ok()
}

/// Whether Apple's driver looks after the iPad: on a new PC Windows gets it
/// from the internet first.
fn has_driver(id: &str) -> bool {
    let key = HSTRING::from(format!(r"SYSTEM\CurrentControlSet\Enum\{id}"));
    let mut value = [0u16; 512];
    let mut size = std::mem::size_of_val(&value) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            w!("LowerFilters"),
            RRF_RT_REG_MULTI_SZ,
            None,
            Some(value.as_mut_ptr().cast::<c_void>()),
            Some(&mut size),
        )
    };
    let is_it = |filter: &String| filter.eq_ignore_ascii_case(undocumented::FILTER);
    read.is_ok() && split(&value).iter().any(is_it)
}

/// The event Apple's driver looks for. Windows removes it with its last
/// holder.
struct ReadyEvent(HANDLE);
// A handle belongs to the process, not to a thread.
unsafe impl Send for ReadyEvent {}

impl ReadyEvent {
    fn hold() -> io::Result<Self> {
        let event = unsafe { CreateEventW(None, true, false, undocumented::READY_EVENT) };
        event.map(Self).map_err(error)
    }
}

impl Drop for ReadyEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Default)]
pub struct ThisPc {
    event: Option<ReadyEvent>,
    /// Keeps asking for Apple's service until it is dropped.
    service: Option<mpsc::Sender<()>>,
}

impl Pc for ThisPc {
    fn plugged(&mut self) -> Vec<Plugged> {
        let ids: Vec<String> = apple_usb::present_usb_ids()
            .into_iter()
            .filter(|id| apple_mobile_product(id) == Some(IPAD_PRODUCT))
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let mut ports: Vec<(String, String)> = (interfaces().into_iter())
            .filter_map(|path| Some((owner(&path)?, path)))
            .collect();
        ids.iter()
            .map(|id| {
                let port = ports.iter().position(|(of, _)| of.eq_ignore_ascii_case(id));
                Plugged {
                    key: super::key(id.rsplit('\\').next().unwrap_or_default()),
                    driver: has_driver(id),
                    port: port.map(|at| ports.swap_remove(at).1),
                    arrived: arrived(id),
                }
            })
            .collect()
    }

    fn hold(&mut self) -> io::Result<()> {
        self.event = Some(ReadyEvent::hold()?);
        Ok(())
    }

    fn let_go(&mut self) {
        self.event = None;
    }

    fn open(&self) -> OpenPipe {
        Arc::new(|path| Ok(Arc::new(Interface::open(path)?) as Arc<dyn Pipe>))
    }

    fn start_service(&mut self) {
        // Starting it takes a while, and it may end when nobody asks for it
        // any more.
        let (hold, held) = mpsc::channel::<()>();
        self.service = Some(hold);
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let class = &undocumented::SERVICE;
            match CoCreateInstance::<_, windows::core::IUnknown>(class, None, CLSCTX_LOCAL_SERVER) {
                Ok(service) => {
                    info!("Apple's service was asked to start");
                    let _ = held.recv();
                    drop(service);
                }
                Err(error) => warn!(%error, "Apple's service doesn't start"),
            }
            CoUninitialize();
        });
    }

    fn leave_service(&mut self) {
        self.service = None;
    }

    fn open_app(&mut self) {
        apple_usb::open_apple_devices();
    }

    fn apple_devices(&mut self) -> bool {
        apple_usb::apple_devices_installed()
    }

    fn install(&mut self, install: Install) {
        store::start(install);
    }
}

/// An open device, for requests from several threads at once.
struct Device(HANDLE);
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A request on its way. Windows has the addresses of both until it is done.
struct Request {
    overlapped: Box<OVERLAPPED>,
    buffer: Vec<u8>,
}
unsafe impl Send for Request {}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.overlapped.hEvent) };
    }
}

impl Device {
    fn open(path: &str) -> io::Result<Self> {
        let handle = unsafe {
            CreateFileW(
                &HSTRING::from(path),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        };
        handle.map(Self).map_err(error)
    }

    /// Sends a request with `len` bytes of `buffer` for both directions.
    fn begin(&self, code: u32, buffer: Vec<u8>, len: usize) -> io::Result<Request> {
        debug_assert!(len <= buffer.len());
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(error)?;
        let overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut request = Request {
            overlapped: Box::new(overlapped),
            buffer,
        };
        let data: *mut c_void = request.buffer.as_mut_ptr().cast();
        let started = unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(data.cast_const()),
                len as u32,
                Some(data),
                len as u32,
                None,
                Some(&mut *request.overlapped),
            )
        };
        match started {
            Err(failed) if failed.code() != ERROR_IO_PENDING.to_hresult() => Err(error(failed)),
            _ => Ok(request),
        }
    }

    /// Waits until a request is done: its buffer, and how much is in it.
    fn end(&self, mut request: Request) -> io::Result<(Vec<u8>, usize)> {
        let mut done = 0;
        let result = unsafe { GetOverlappedResult(self.0, &*request.overlapped, &mut done, true) };
        result.map_err(error)?;
        Ok((std::mem::take(&mut request.buffer), done as usize))
    }

    fn ask(&self, code: u32, buffer: Vec<u8>) -> io::Result<Vec<u8>> {
        let len = buffer.len();
        Ok(self.end(self.begin(code, buffer, len)?)?.0)
    }
}

/// The interface apps are reached through, through Apple's driver.
struct Interface {
    device: Device,
    reads: undocumented::Pipe,
    writes: undocumented::Pipe,
    /// Packets that are not on the cable yet, the oldest first.
    going: Mutex<VecDeque<Request>>,
}

impl Interface {
    fn open(path: &str) -> io::Result<Self> {
        let device = Device::open(&format!("{path}{}", undocumented::PIPES))?;
        let (code, len) = undocumented::SET_UP;
        device.ask(code, vec![0; len])?;
        let (reads, writes) = undocumented::pipes(|code, about| {
            about.copy_from_slice(&device.ask(code, about.to_vec())?);
            Ok(())
        })?;
        Ok(Self {
            device,
            reads,
            writes,
            going: Mutex::default(),
        })
    }
}

impl Pipe for Interface {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(32 * 1024);
        let request = self.device.begin(self.reads.read(), vec![0; len], len)?;
        let (data, n) = self.device.end(request)?;
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    /// Only the thread that writes comes here.
    fn write(&self, packet: Vec<u8>) -> io::Result<()> {
        let mut going = self.going.lock();
        while going.len() >= ON_THE_WAY {
            if let Some(oldest) = going.pop_front() {
                self.device.end(oldest)?;
            }
        }
        let (code, len) = (self.writes.write(), packet.len());
        going.push_back(self.device.begin(code, packet, len)?);
        // A full last packet doesn't end the transfer; an empty one does.
        if len.is_multiple_of(self.writes.packet) {
            going.push_back(self.device.begin(code, vec![0; 1], 0)?);
        }
        Ok(())
    }

    fn close(&self) {
        for code in [self.reads.abort(), self.writes.abort()] {
            if let Ok(request) = self.device.begin(code, vec![0; 1], 0) {
                let _ = self.device.end(request);
            }
        }
        let _ = unsafe { CancelIoEx(self.device.0, None) };
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        let _ = unsafe { CancelIoEx(self.device.0, None) };
        // Windows may still read from them.
        for request in self.going.lock().drain(..) {
            let _ = self.device.end(request);
        }
    }
}
