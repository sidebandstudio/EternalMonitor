//! Announces this Mac through macOS' own Bonjour service (`dns_sd.h`).
//!
//! The app never answers for the Mac's name itself, as `mdns-sd` does on
//! Windows: macOS takes another answer to its own name for a second computer
//! that is called the same, and gives itself the next number
//! ("MacBook-Pro-2.local") each time. So on a Mac the app has no responder.
//! macOS adds the Mac's addresses, follows them when they change, and says
//! goodbye when the app ends in any way.

use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dispatch2::{DispatchQueue, DispatchRetained};
use tracing::{error, info, warn};

use crate::discovery::{announced_names, txt_entries, SERVICE_TYPE};
use crate::stats::PIPELINE_STATS;

type ServiceRef = *mut c_void;
type Reply = extern "C-unwind" fn(
    service: ServiceRef,
    flags: u32,
    error: i32,
    name: *const c_char,
    kind: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
);

// In libSystem.
extern "C-unwind" {
    fn DNSServiceRegister(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt: *const c_void,
        reply: Reply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceUpdateRecord(
        service: ServiceRef,
        record: *mut c_void,
        flags: u32,
        len: u16,
        data: *const c_void,
        ttl: u32,
    ) -> i32;
    fn DNSServiceSetDispatchQueue(service: ServiceRef, queue: &DispatchQueue) -> i32;
    fn DNSServiceRefDeallocate(service: ServiceRef);
}

/// The service, announced until this is dropped.
pub struct Announcement {
    service: ServiceRef,
    queue: DispatchRetained<DispatchQueue>,
    /// macOS ended or refused it. It has to be made again.
    ended: Arc<AtomicBool>,
}

// SAFETY: a `DNSServiceRef` belongs to no thread. macOS uses it on `queue`,
// where it is also changed and given back.
unsafe impl Send for Announcement {}

impl Announcement {
    /// `shown` is the name iPads show, `proto` the newest protocol this Mac
    /// speaks.
    pub fn start(port: u16, shown: &str, proto: &str) -> Option<Self> {
        let (_, instance) = announced_names();
        let (kind, domain) = SERVICE_TYPE
            .trim_end_matches('.')
            .rsplit_once('.')
            .expect("the service type names its domain");
        let [name, kind, domain] = [&instance, kind, domain].map(CString::new);
        let (Ok(name), Ok(kind), Ok(domain)) = (name, kind, domain) else {
            error!("This Mac's name can't be announced");
            return None;
        };
        let txt = txt_record(shown, proto);
        let ended = Arc::new(AtomicBool::new(false));
        let queue = DispatchQueue::new("com.sidebandstudio.eternalmonitor.bonjour", None);
        let mut service: ServiceRef = std::ptr::null_mut();
        // SAFETY: the strings and the record outlive the call, which copies
        // them. `ended` outlives the service: `drop` ends it first.
        let status = unsafe {
            let status = DNSServiceRegister(
                &mut service,
                0,
                0, // Every network this Mac is on.
                name.as_ptr(),
                kind.as_ptr(),
                domain.as_ptr(),
                // No host: the service is on this Mac under the name macOS
                // has for it, whatever that is at the time.
                std::ptr::null(),
                port.to_be(),
                txt.len() as u16,
                txt.as_ptr().cast(),
                registered,
                Arc::as_ptr(&ended).cast_mut().cast(),
            );
            if status == 0 {
                DNSServiceSetDispatchQueue(service, &queue)
            } else {
                status
            }
        };
        if status != 0 {
            error!(status, "Failed to register mDNS service");
            if !service.is_null() {
                // SAFETY: registered above and never given to the queue.
                unsafe { DNSServiceRefDeallocate(service) };
            }
            return None;
        }
        info!(port, instance, "mDNS service registering with macOS");
        Some(Self {
            service,
            queue,
            ended,
        })
    }

    /// iPads show `shown` from now on. The service keeps its name.
    pub fn rename(&self, shown: &str, proto: &str) {
        let txt = txt_record(shown, proto);
        let service = Service(self.service);
        let mut status = 0;
        self.queue.exec_sync(|| {
            let service = &service;
            // SAFETY: on its queue. Without a record it is the TXT record,
            // which the call copies.
            status = unsafe {
                DNSServiceUpdateRecord(
                    service.0,
                    std::ptr::null_mut(),
                    0,
                    txt.len() as u16,
                    txt.as_ptr().cast(),
                    0, // As long as macOS keeps such a record.
                )
            };
        });
        if status == 0 {
            info!("The new name of this Mac is announced");
        } else {
            warn!(status, "The new name of this Mac can't be announced");
        }
    }

    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
}

/// The service on its way to its queue.
struct Service(ServiceRef);
// SAFETY: as for `Announcement`.
unsafe impl Send for Service {}
unsafe impl Sync for Service {}

impl Drop for Announcement {
    fn drop(&mut self) {
        let service = Service(self.service);
        self.queue.exec_sync(move || {
            let service = service;
            // SAFETY: on its queue, once; no reply comes after this.
            unsafe { DNSServiceRefDeallocate(service.0) };
        });
    }
}

extern "C-unwind" fn registered(
    _service: ServiceRef,
    _flags: u32,
    error: i32,
    _name: *const c_char,
    _kind: *const c_char,
    _domain: *const c_char,
    ended: *mut c_void,
) {
    PIPELINE_STATS.lock().mdns_active = error == 0;
    if error == 0 {
        info!("mDNS service registered — iPad can now discover this host");
    } else {
        warn!(error, "macOS doesn't announce this Mac");
        // SAFETY: the `AtomicBool` of the announcement, which outlives it.
        unsafe { &*ended.cast::<AtomicBool>() }.store(true, Ordering::SeqCst);
    }
}

/// The TXT record: each entry behind its length.
fn txt_record(shown: &str, proto: &str) -> Vec<u8> {
    let mut record = Vec::new();
    for (key, value) in txt_entries(shown, proto) {
        let entry = format!("{key}={value}");
        record.push(entry.len() as u8);
        record.extend_from_slice(entry.as_bytes());
    }
    record
}

#[cfg(test)]
mod tests {
    //! Nothing is announced here; `tests/mac_name.rs` does that.
    use super::*;

    #[test]
    fn the_txt_record_says_what_the_ipad_reads() {
        let version = concat!("version=", env!("CARGO_PKG_VERSION"));
        let mut expected = vec![version.len() as u8];
        expected.extend_from_slice(version.as_bytes());
        expected
            .extend_from_slice(b"\x07proto=2\x0eplatform=macos\x13name=Studio\xe2\x80\x99s Mac");
        assert_eq!(txt_record("Studio’s Mac", "2"), expected);
    }
}
