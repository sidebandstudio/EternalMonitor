//! Read only. This runs on one dedicated thread, never on a media thread.
use windows::core::{w, BSTR, VARIANT};
use windows::Win32::NetworkManagement::IpHelper::{
    GetIfEntry2, GetUnicastIpAddressEntry, MIB_IF_ROW2, MIB_UNICASTIPADDRESS_ROW,
};
use windows::Win32::Networking::WinSock::{IpDadStatePreferred, AF_INET, SOCKADDR_IN};
use windows::Win32::System::Com::{
    CoCreateInstance, CoSetProxyBlanket, CLSCTX_INPROC_SERVER, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Power::{
    DevicePowerClose, DevicePowerEnumDevices, DevicePowerOpen, GetPwrCapabilities,
    DEVICEPOWER_FILTER_DEVICES_PRESENT, DEVICEPOWER_FILTER_WAKEENABLED,
    PDCAP_WAKE_FROM_S3_SUPPORTED, SYSTEM_POWER_CAPABILITIES,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Wmi::{
    IWbemLocator, WbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_FALSE,
};

use super::{card, Wake};
use crate::firewall::windows_policy::Apartment;

fn text(buffer: &[u16]) -> String {
    let n = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..n]).to_lowercase()
}

struct Power;
impl Drop for Power {
    fn drop(&mut self) {
        unsafe { DevicePowerClose() };
    }
}

impl Power {
    fn devices(&self, filter: u32) -> Vec<String> {
        let mut names = Vec::new();
        let mut buffer = vec![0u16; 16384];
        for index in 0..4096 {
            let mut size = std::mem::size_of_val(buffer.as_slice()) as u32;
            let ok = unsafe {
                DevicePowerEnumDevices(
                    index,
                    DEVICEPOWER_FILTER_DEVICES_PRESENT | filter,
                    PDCAP_WAKE_FROM_S3_SUPPORTED.0,
                    Some(buffer.as_mut_ptr().cast()),
                    &mut size,
                )
            };
            if !ok.as_bool() {
                break;
            }
            names.push(text(&buffer));
        }
        names
    }
}

/// Windows can arm a device for other wake patterns. Require a positive
/// magic-packet setting for this same card as well.
fn magic_settings() -> windows::core::Result<Vec<(String, bool)>> {
    let _apartment = Apartment::new()?;
    let locator: IWbemLocator =
        unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)? };
    let empty = BSTR::new();
    let service = unsafe {
        locator.ConnectServer(
            &BSTR::from(r"ROOT\StandardCimv2"),
            &empty,
            &empty,
            &empty,
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &empty,
            None,
        )?
    };
    unsafe {
        CoSetProxyBlanket(
            &service,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
    }
    let rows = unsafe {
        service.ExecQuery(&BSTR::from("WQL"),
            &BSTR::from("SELECT InterfaceDescription, WakeOnMagicPacket FROM MSFT_NetAdapterPowerManagementSettingData"),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)?
    };
    let mut found = Vec::new();
    loop {
        let mut batch = [None];
        let mut count = 0;
        let result = unsafe { rows.Next(2000, &mut batch, &mut count) };
        if result.0 == WBEM_S_FALSE.0 {
            return Ok(found);
        }
        result.ok()?;
        let [Some(row)] = batch else {
            return Ok(Vec::new());
        };
        let mut name = VARIANT::default();
        let mut mode = VARIANT::default();
        unsafe {
            row.Get(w!("InterfaceDescription"), 0, &mut name, None, None)?;
            row.Get(w!("WakeOnMagicPacket"), 0, &mut mode, None, None)?;
        }
        found.push((
            BSTR::try_from(&name)?.to_string().to_lowercase(),
            u32::try_from(&mode).ok() == Some(2),
        ));
    }
}

pub(super) fn read() -> Option<Vec<Wake>> {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    let s3 = unsafe { GetPwrCapabilities(&mut caps) }.as_bool()
        && caps.SystemS3.as_bool()
        && !caps.AoAc.as_bool();
    let (supported, armed) = if unsafe { DevicePowerOpen(0) }.as_bool() {
        let power = Power;
        (
            power.devices(0),
            power.devices(DEVICEPOWER_FILTER_WAKEENABLED),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let settings = magic_settings().unwrap_or_default();
    let mut cards = Vec::new();
    crate::network::native_adapters(|adapter, native| {
        if !adapter.up || !matches!(native.IfType, 6 | 71) {
            return;
        }
        let mut row = MIB_IF_ROW2 {
            InterfaceLuid: native.Luid,
            ..Default::default()
        };
        // HardwareInterface is the first bit of InterfaceAndOperStatusFlags.
        if unsafe { GetIfEntry2(&mut row) }.is_err()
            || row.InterfaceAndOperStatusFlags._bitfield & 1 == 0
            || row.PhysicalAddressLength != 6
        {
            return;
        }
        let name = text(&row.Description);
        let mut matching = settings.iter().filter(|(id, _)| *id == name);
        let magic = matches!(matching.next(), Some((_, true))) && matching.next().is_none();
        let enabled = magic && armed.contains(&name);
        let sleep = s3 && supported.contains(&name);
        let mut next = native.FirstUnicastAddress;
        while !next.is_null() {
            // GetAdaptersAddresses owns this list throughout the callback.
            let address = unsafe { &*next };
            next = address.Next;
            let socket = address.Address.lpSockaddr;
            if socket.is_null() || unsafe { (*socket).sa_family } != AF_INET {
                continue;
            }
            let addr = unsafe { *socket.cast::<SOCKADDR_IN>() };
            let mut entry = MIB_UNICASTIPADDRESS_ROW {
                InterfaceLuid: native.Luid,
                ..Default::default()
            };
            entry.Address.Ipv4 = addr;
            if unsafe { GetUnicastIpAddressEntry(&mut entry) }.is_err()
                || entry.SkipAsSource.as_bool()
                || entry.DadState != IpDadStatePreferred
            {
                continue;
            }
            let ip = unsafe { addr.sin_addr.S_un.S_addr }.to_ne_bytes();
            let mac = std::array::from_fn(|i| row.PhysicalAddress[i]);
            if let Some(value) = card(ip, entry.OnLinkPrefixLength, mac, enabled, sleep) {
                cards.push(value);
            }
        }
    })?;
    Some(cards)
}
