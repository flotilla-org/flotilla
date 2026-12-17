//! A Hyper-V socket (`AF_HYPERV`) to a service in a VM: the guest's vsock
//! listener, reached by the VM's runtime id and the port's service GUID.
use crate::module::ByteStream;
use std::{io, os::windows::io::FromRawSocket, sync::OnceLock, time::Duration};
use windows_sys::{
    Win32::{
        Networking::WinSock::{
            AF_HYPERV, INVALID_SOCKET, SOCK_STREAM, SOCKADDR, WSADATA, WSASocketW, WSAStartup, closesocket, connect as connect_socket,
            setsockopt,
        },
        System::Hypervisor::{HV_PROTOCOL_RAW, HVSOCKET_CONNECT_TIMEOUT, HVSOCKET_CONNECT_TIMEOUT_MAX, SOCKADDR_HV},
    },
    core::GUID,
};

/// A GUID from its text: 32 hex digits, hyphens anywhere, in one pair of
/// braces or none.
pub fn parse_guid(text: &str) -> Option<GUID> {
    let bare = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')).unwrap_or(text);
    let hex: String = bare.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)
}

fn winsock() -> io::Result<()> {
    static STARTED: OnceLock<i32> = OnceLock::new();
    // SAFETY: WSAStartup writes `data`; Winsock 2.2, never cleaned up.
    let started = *STARTED.get_or_init(|| unsafe {
        let mut data: WSADATA = std::mem::zeroed();
        WSAStartup(0x0202, &mut data)
    });
    if started == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(started)) }
}

/// A connection to `service` in the VM `vm`, given up after `timeout`, which
/// Hyper-V's own connect timeout enforces.
pub async fn connect(vm: GUID, service: GUID, timeout: Duration) -> io::Result<ByteStream> {
    // At least 1 ms, since what Hyper-V makes of 0 is not documented, and at
    // most the most Hyper-V takes (5 minutes, `HVSOCKET_CONNECT_TIMEOUT_MAX`).
    // The settings bound one attempt by `connect_attempt_millis`, whatever
    // `connect_seconds` allows in all.
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX).clamp(1, HVSOCKET_CONNECT_TIMEOUT_MAX);
    let socket = tokio::task::spawn_blocking(move || -> io::Result<std::net::TcpStream> {
        winsock()?;
        // SAFETY: a plain socket call; checked below.
        let socket = unsafe { WSASocketW(i32::from(AF_HYPERV), SOCK_STREAM, HV_PROTOCOL_RAW as i32, std::ptr::null(), 0, 0) };
        if socket == INVALID_SOCKET {
            return Err(io::Error::last_os_error());
        }
        let close = |error: io::Error| {
            // SAFETY: the socket is ours and not yet handed on.
            unsafe { closesocket(socket) };
            error
        };
        // SAFETY: a u32 option of the Hyper-V socket level.
        let set = unsafe { setsockopt(socket, HV_PROTOCOL_RAW as i32, HVSOCKET_CONNECT_TIMEOUT as i32, (&raw const millis).cast(), 4) };
        if set != 0 {
            return Err(close(io::Error::last_os_error()));
        }
        let address = SOCKADDR_HV { Family: AF_HYPERV, Reserved: 0, VmId: vm, ServiceId: service };
        // SAFETY: `address` is a SOCKADDR_HV of its own size.
        let connected =
            unsafe { connect_socket(socket, (&raw const address).cast::<SOCKADDR>(), std::mem::size_of::<SOCKADDR_HV>() as i32) };
        if connected != 0 {
            return Err(close(io::Error::last_os_error()));
        }
        // SAFETY: a connected stream socket, owned from here on.
        Ok(unsafe { std::net::TcpStream::from_raw_socket(socket as u64) })
    })
    .await
    .map_err(io::Error::other)??;
    // Tokio polls any Winsock stream socket through AFD, as it does TCP's.
    socket.set_nonblocking(true)?;
    Ok(Box::new(tokio::net::TcpStream::from_std(socket)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A GUID parses from 32 hex digits, hyphenated or not, in one pair of
    // braces or none; a sign, a stray brace or a non-hex digit is refused.
    #[test]
    fn guids_parse_strictly() {
        let fields = |g: GUID| (g.data1, g.data2, g.data3, g.data4);
        let id = fields(GUID::from_u128(0x0000_0400_facb_11e6_bd58_6400_6a79_86d3));
        let same = |text: &str| parse_guid(text).map(fields);
        for text in ["00000400-facb-11e6-bd58-64006a7986d3", "{00000400-FACB-11E6-BD58-64006A7986D3}", "00000400facb11e6bd5864006a7986d3"] {
            assert_eq!(same(text), Some(id), "{text}");
        }
        for text in [
            "+0000400facb11e6bd5864006a7986d3",
            "{{00000400-facb-11e6-bd58-64006a7986d3}}",
            "{00000400-facb-11e6-bd58-64006a7986d3",
            "g0000400facb11e6bd5864006a7986d3",
            "",
        ] {
            assert_eq!(same(text), None, "{text}");
        }
    }
}
