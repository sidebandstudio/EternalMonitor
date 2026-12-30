//! Preserve the local IPv4 address of a UDP flow on a wildcard socket.
//! Use Tokio's readiness even when the individual I/O calls go to the OS.

use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::io::Interest;
use tokio::net::UdpSocket;

use super::link::PeerId;

static RECEIVE_WARNED: AtomicBool = AtomicBool::new(false);
static SEND_WARNED: AtomicBool = AtomicBool::new(false);
const REJECTED_ROUTE_LIMIT: usize = 64;
/// How long a rejected source is skipped before one send tries it again. An
/// adapter that lost its address for a moment has it back.
const REJECTED_ROUTE_RETRY: Duration = Duration::from_secs(5);

struct RejectedRoute {
    route: (SocketAddrV4, Ipv4Addr),
    at: Instant,
}

pub(super) struct PacketInfo {
    receiver: platform::PacketInfo,
    // Each socket remembers a bounded set of source addresses it cannot
    // use for particular peers. A new bind starts with a clean cache.
    rejected_routes: Mutex<VecDeque<RejectedRoute>>,
    // Lets the send path skip the lock and the clock while none is rejected.
    any_rejected: AtomicBool,
}

impl PacketInfo {
    fn try_send_from(
        &self,
        destination: SocketAddrV4,
        source: Ipv4Addr,
        now: impl Fn() -> Instant,
        send: impl FnOnce() -> io::Result<usize>,
    ) -> Option<io::Result<usize>> {
        let route = (destination, source);
        let mut retrying = false;
        if self.any_rejected.load(Ordering::Relaxed) {
            let rejected = self.rejected_routes.lock();
            if let Some(entry) = rejected.iter().find(|entry| entry.route == route) {
                if now().saturating_duration_since(entry.at) < REJECTED_ROUTE_RETRY {
                    return None;
                }
                retrying = true;
            }
        }
        // The send runs without the lock: other senders on this socket
        // never wait on it.
        let result = send();
        let refused = result.as_ref().is_err_and(|error| {
            error
                .raw_os_error()
                .is_some_and(|code| platform::SOURCE_ERRORS.contains(&code))
        });
        if refused || (retrying && result.is_ok()) {
            let mut rejected = self.rejected_routes.lock();
            rejected.retain(|entry| entry.route != route);
            if refused {
                if rejected.len() == REJECTED_ROUTE_LIMIT {
                    rejected.pop_front();
                }
                rejected.push_back(RejectedRoute { route, at: now() });
            }
            self.any_rejected
                .store(!rejected.is_empty(), Ordering::Relaxed);
        }
        Some(result)
    }
}

/// Linux can cap even a requested 4 MiB socket buffer to a few hundred
/// KiB. A burst of packets too large for our receive buffer must not crowd
/// a valid HELLO or repair request out of that queue. Filter this socket
/// only, without changing system socket limits or requiring privileges.
#[cfg(target_os = "linux")]
fn reject_oversize(socket: &socket2::Socket) -> io::Result<()> {
    // A UDP socket filter sees the UDP header plus the payload. Load the
    // length, branch past "accept" for an oversized packet, and drop it.
    use libc::{sock_filter, BPF_JGT, BPF_JMP, BPF_K, BPF_LD, BPF_LEN, BPF_RET, BPF_W};
    let statement = |code: u32, jt, k| sock_filter {
        code: code as u16,
        jt,
        jf: 0,
        k,
    };
    const HEADER: u32 = 8;
    socket.attach_filter(&[
        statement(BPF_LD | BPF_W | BPF_LEN, 0, 0),
        statement(
            BPF_JMP | BPF_JGT | BPF_K,
            1,
            HEADER + super::link::UDP_CAPACITY as u32,
        ),
        statement(BPF_RET | BPF_K, 0, u32::MAX),
        statement(BPF_RET | BPF_K, 0, 0),
    ])
}

pub(super) fn configure_before_bind(socket: &socket2::Socket, address: SocketAddr) {
    #[cfg(target_os = "linux")]
    if let Err(error) = reject_oversize(socket) {
        tracing::debug!(%error, "Kernel cannot discard oversized stream packets before queueing");
    }
    if !matches!(address, SocketAddr::V4(addr) if addr.ip().is_unspecified()) {
        return;
    }
    // Some kernels attach metadata when the datagram is queued. A HELLO
    // can reach the port between bind and the link starting its first read.
    if let Err(error) = platform::enable_option(socket) {
        warn_setup(&error);
    }
}

pub(super) fn enable(socket: &UdpSocket) -> Option<PacketInfo> {
    if !matches!(socket.local_addr(), Ok(SocketAddr::V4(addr)) if addr.ip().is_unspecified()) {
        return None;
    }
    match platform::PacketInfo::enable(socket) {
        Ok(receiver) => Some(PacketInfo {
            receiver,
            rejected_routes: Mutex::default(),
            any_rejected: AtomicBool::new(false),
        }),
        Err(error) => {
            warn_setup(&error);
            None
        }
    }
}

fn warn_setup(error: &io::Error) {
    if !RECEIVE_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(%error, "Could not enable UDP packet info; using the default reply address");
    }
}

pub(super) async fn receive(
    socket: &UdpSocket,
    info: &PacketInfo,
    buffer: &mut [u8],
) -> io::Result<(usize, PeerId)> {
    let received = socket
        .async_io(Interest::READABLE, || info.receiver.receive(socket, buffer))
        .await;
    match received {
        Ok((len, addr, local_ip)) => {
            let mut peer = PeerId::udp(addr);
            peer.local_ip = local_ip
                .filter(|ip| !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast());
            if local_ip.is_none() && !RECEIVE_WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!("UDP packet info was missing; using the default reply address");
            }
            Ok((len, peer))
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) =>
        {
            if !RECEIVE_WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(%error, "Could not receive UDP packet info; using the default reply address");
            }
            let (len, addr) = socket.recv_from(buffer).await?;
            Ok((len, PeerId::udp(addr)))
        }
        Err(error) => Err(error),
    }
}

/// Sends without waiting, from `local_ip` when packet info is on. A full
/// socket buffer returns `WouldBlock`, so the caller can time the wait.
pub(super) fn try_send(
    socket: &UdpSocket,
    info: &Option<PacketInfo>,
    local_ip: Option<Ipv4Addr>,
    addr: SocketAddr,
    datagram: &[u8],
) -> io::Result<usize> {
    let pinned = match (info, local_ip, addr) {
        (Some(info), Some(local_ip), SocketAddr::V4(destination)) => {
            info.try_send_from(destination, local_ip, Instant::now, || {
                socket.try_io(Interest::WRITABLE, || {
                    platform::send(socket, destination, local_ip, datagram)
                })
            })
        }
        _ => None,
    };
    if let Some(sent) = pinned {
        match sent {
            Ok(_) => return sent,
            Err(ref error) if error.kind() == io::ErrorKind::WouldBlock => return sent,
            // The caller already handles congestion. A second send would
            // use the same full socket buffer.
            Err(ref error) if super::congestion::is_no_buffer_space(error) => return sent,
            Err(error) => {
                if !SEND_WARNED.swap(true, Ordering::Relaxed) {
                    tracing::warn!(%error, "Could not send UDP from the requested local address; retrying with the default");
                }
            }
        }
    }
    socket.try_send_to(datagram, addr)
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::os::fd::AsRawFd;
    use std::ptr;

    use libc::{cmsghdr, in_pktinfo, iovec, msghdr, sockaddr_in};
    use tokio::net::UdpSocket;

    #[repr(C)]
    struct Control {
        header: cmsghdr,
        info: in_pktinfo,
    }

    #[cfg(target_os = "macos")]
    const CONTROL_LEN: libc::socklen_t = control_len() as libc::socklen_t;
    #[cfg(target_os = "linux")]
    const CONTROL_LEN: libc::size_t = control_len();

    const fn control_len() -> usize {
        std::mem::offset_of!(Control, info) + size_of::<in_pktinfo>()
    }

    // SAFETY: the CMSG size helpers only do arithmetic on these fixed sizes.
    const _: () = {
        let info_size = size_of::<in_pktinfo>() as u32;
        assert!(control_len() == unsafe { libc::CMSG_LEN(info_size) } as usize);
        assert!(size_of::<Control>() == unsafe { libc::CMSG_SPACE(info_size) } as usize);
    };

    pub struct PacketInfo;

    pub(super) const SOURCE_ERRORS: [i32; 2] = [libc::EINVAL, libc::EADDRNOTAVAIL];

    pub fn enable_option(socket: &impl AsRawFd) -> io::Result<()> {
        let on: libc::c_int = 1;
        // SAFETY: the socket is live and the option value is a C int.
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_PKTINFO,
                ptr::from_ref(&on).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    impl PacketInfo {
        pub fn enable(socket: &UdpSocket) -> io::Result<Self> {
            enable_option(socket)?;
            Ok(Self)
        }

        pub fn receive(
            &self,
            socket: &UdpSocket,
            buffer: &mut [u8],
        ) -> io::Result<(usize, SocketAddr, Option<Ipv4Addr>)> {
            // SAFETY: these C structs consist of integers, pointers and
            // nested structs that also accept zero.
            let (mut addr, mut control, mut message): (sockaddr_in, Control, msghdr) =
                unsafe { zeroed() };
            let mut data = iovec {
                iov_base: buffer.as_mut_ptr().cast(),
                iov_len: buffer.len(),
            };
            message.msg_name = ptr::from_mut(&mut addr).cast();
            message.msg_namelen = size_of::<sockaddr_in>() as libc::socklen_t;
            message.msg_iov = &mut data;
            message.msg_iovlen = 1;
            message.msg_control = ptr::from_mut(&mut control).cast();
            message.msg_controllen = size_of::<Control>() as _;
            // SAFETY: all message pointers refer to live writable stack
            // storage or the supplied buffer. The socket is nonblocking.
            let len = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut message, 0) };
            if len < 0 {
                return Err(io::Error::last_os_error());
            }
            let local_ip = (message.msg_controllen >= CONTROL_LEN
                && control.header.cmsg_len == CONTROL_LEN
                && control.header.cmsg_level == libc::IPPROTO_IP
                && control.header.cmsg_type == libc::IP_PKTINFO)
                .then(|| Ipv4Addr::from(control.info.ipi_addr.s_addr.to_ne_bytes()));
            let peer = SocketAddr::from((
                Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()),
                u16::from_be(addr.sin_port),
            ));
            Ok((len as usize, peer, local_ip))
        }
    }

    pub fn send(
        socket: &UdpSocket,
        destination: SocketAddrV4,
        source: Ipv4Addr,
        datagram: &[u8],
    ) -> io::Result<usize> {
        let addr = socket2::SockAddr::from(destination);
        // SAFETY: zero is valid for the integers and pointers in both structs.
        let (mut control, mut message): (Control, msghdr) = unsafe { zeroed() };
        control.header.cmsg_len = CONTROL_LEN;
        control.header.cmsg_level = libc::IPPROTO_IP;
        control.header.cmsg_type = libc::IP_PKTINFO;
        // A zero interface index lets the kernel route using this address.
        control.info.ipi_spec_dst.s_addr = u32::from_ne_bytes(source.octets());
        let mut data = iovec {
            iov_base: datagram.as_ptr().cast_mut().cast(),
            iov_len: datagram.len(),
        };
        message.msg_name = addr.as_ptr().cast_mut().cast();
        message.msg_namelen = addr.len();
        message.msg_iov = &mut data;
        message.msg_iovlen = 1;
        message.msg_control = ptr::from_mut(&mut control).cast();
        message.msg_controllen = CONTROL_LEN;
        // SAFETY: all message pointers are valid for the given lengths.
        // sendmsg only reads the borrowed destination and datagram.
        let len = unsafe { libc::sendmsg(socket.as_raw_fd(), &message, 0) };
        if len < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(len as usize)
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::mem::{size_of, size_of_val};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::os::windows::io::AsRawSocket;
    use std::ptr;

    use tokio::net::UdpSocket;
    use windows::core::PSTR;
    use windows::Win32::Networking::WinSock::{
        setsockopt, WSAGetLastError, WSAIoctl, WSASendMsg, AF_INET, CMSGHDR, IN_ADDR, IN_ADDR_0,
        IN_PKTINFO, IPPROTO_IP, IP_PKTINFO, LPFN_WSARECVMSG, SIO_GET_EXTENSION_FUNCTION_POINTER,
        SOCKADDR_IN, SOCKET, SOCKET_ERROR, WSABUF, WSAEADDRNOTAVAIL, WSAEINVAL, WSAID_WSARECVMSG,
        WSAMSG,
    };

    #[repr(C)]
    #[derive(Default)]
    struct Control {
        header: CMSGHDR,
        info: IN_PKTINFO,
    }

    const CONTROL_LEN: usize = size_of::<CMSGHDR>() + size_of::<IN_PKTINFO>();
    const _: () = assert!(std::mem::offset_of!(Control, info) == size_of::<CMSGHDR>());

    fn socket_handle(socket: &impl AsRawSocket) -> SOCKET {
        SOCKET(socket.as_raw_socket() as usize)
    }

    fn last_error() -> io::Error {
        io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0)
    }

    pub(super) const SOURCE_ERRORS: [i32; 2] = [WSAEINVAL.0, WSAEADDRNOTAVAIL.0];

    pub fn enable_option(socket: &impl AsRawSocket) -> io::Result<()> {
        // SAFETY: IP_PKTINFO takes a 32-bit on/off value and the socket is live.
        let result = unsafe {
            setsockopt(
                socket_handle(socket),
                IPPROTO_IP.0,
                IP_PKTINFO,
                Some(&1u32.to_ne_bytes()),
            )
        };
        if result == SOCKET_ERROR {
            return Err(last_error());
        }
        Ok(())
    }

    pub struct PacketInfo {
        receive_msg: LPFN_WSARECVMSG,
    }

    impl PacketInfo {
        pub fn enable(socket: &UdpSocket) -> io::Result<Self> {
            enable_option(socket)?;
            let socket = socket_handle(socket);
            let mut receive_msg: LPFN_WSARECVMSG = None;
            let mut written = 0;
            // SAFETY: the GUID identifies WSARecvMsg and the result buffer
            // holds one pointer with the matching Winsock function type.
            let result = unsafe {
                WSAIoctl(
                    socket,
                    SIO_GET_EXTENSION_FUNCTION_POINTER,
                    Some(ptr::from_ref(&WSAID_WSARECVMSG).cast()),
                    size_of_val(&WSAID_WSARECVMSG) as u32,
                    Some(ptr::from_mut(&mut receive_msg).cast()),
                    size_of::<LPFN_WSARECVMSG>() as u32,
                    &mut written,
                    None,
                    None,
                )
            };
            if result == SOCKET_ERROR {
                return Err(last_error());
            }
            if written != size_of::<LPFN_WSARECVMSG>() as u32 || receive_msg.is_none() {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "WSARecvMsg"));
            }
            Ok(Self { receive_msg })
        }

        pub fn receive(
            &self,
            socket: &UdpSocket,
            buffer: &mut [u8],
        ) -> io::Result<(usize, SocketAddr, Option<Ipv4Addr>)> {
            let mut addr = SOCKADDR_IN::default();
            let mut control = Control::default();
            let mut data = WSABUF {
                len: buffer.len() as u32,
                buf: PSTR(buffer.as_mut_ptr()),
            };
            let mut message = WSAMSG {
                name: ptr::from_mut(&mut addr).cast(),
                namelen: size_of::<SOCKADDR_IN>() as i32,
                lpBuffers: &mut data,
                dwBufferCount: 1,
                Control: WSABUF {
                    len: size_of::<Control>() as u32,
                    buf: PSTR(ptr::from_mut(&mut control).cast()),
                },
                dwFlags: 0,
            };
            let mut len = 0;
            // SAFETY: the function was resolved for this socket. The message
            // points to writable buffers and no overlapped operation is requested.
            let result = unsafe {
                (self.receive_msg.unwrap())(
                    socket_handle(socket),
                    &mut message,
                    &mut len,
                    ptr::null_mut(),
                    None,
                )
            };
            if result == SOCKET_ERROR {
                return Err(last_error());
            }
            let local_ip = (message.Control.len as usize >= CONTROL_LEN
                && control.header.cmsg_len == CONTROL_LEN
                && control.header.cmsg_level == IPPROTO_IP.0
                && control.header.cmsg_type == IP_PKTINFO)
                // SAFETY: Winsock fills this union with a network-order IPv4 address.
                .then(|| {
                    Ipv4Addr::from(unsafe { control.info.ipi_addr.S_un.S_addr }.to_ne_bytes())
                });
            let peer = SocketAddr::from((
                // SAFETY: the address buffer holds an IPv4 sockaddr.
                Ipv4Addr::from(unsafe { addr.sin_addr.S_un.S_addr }.to_ne_bytes()),
                u16::from_be(addr.sin_port),
            ));
            Ok((len as usize, peer, local_ip))
        }
    }

    pub fn send(
        socket: &UdpSocket,
        destination: SocketAddrV4,
        source: Ipv4Addr,
        datagram: &[u8],
    ) -> io::Result<usize> {
        let mut addr = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: destination.port().to_be(),
            sin_addr: in_addr(*destination.ip()),
            sin_zero: [0; 8],
        };
        let mut control = Control {
            header: CMSGHDR {
                cmsg_len: CONTROL_LEN,
                cmsg_level: IPPROTO_IP.0,
                cmsg_type: IP_PKTINFO,
            },
            info: IN_PKTINFO {
                ipi_addr: in_addr(source),
                ipi_ifindex: 0,
            },
        };
        let mut data = WSABUF {
            len: datagram.len() as u32,
            buf: PSTR(datagram.as_ptr().cast_mut()),
        };
        let message = WSAMSG {
            name: ptr::from_mut(&mut addr).cast(),
            namelen: size_of::<SOCKADDR_IN>() as i32,
            lpBuffers: &mut data,
            dwBufferCount: 1,
            Control: WSABUF {
                len: size_of::<Control>() as u32,
                buf: PSTR(ptr::from_mut(&mut control).cast()),
            },
            dwFlags: 0,
        };
        let mut sent = 0;
        // SAFETY: the message's buffers are live for this synchronous send.
        // WSASendMsg does not write into the borrowed datagram.
        if unsafe {
            WSASendMsg(
                socket_handle(socket),
                &message,
                0,
                Some(&mut sent),
                None,
                None,
            )
        } == SOCKET_ERROR
        {
            return Err(last_error());
        }
        Ok(sent as usize)
    }

    fn in_addr(ip: Ipv4Addr) -> IN_ADDR {
        IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(ip.octets()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_receives_the_full_buffer_but_never_an_oversized_prefix() {
        use super::super::link::UDP_CAPACITY;
        let host = crate::transport::bind_stream_socket(([127, 0, 0, 1], 0).into()).unwrap();
        let client = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = host.local_addr().unwrap();
        client.send_to(&[9; UDP_CAPACITY + 1], address).unwrap();
        client.send_to(&[7; UDP_CAPACITY], address).unwrap();
        let mut received = [0; UDP_CAPACITY];
        host.set_nonblocking(false).unwrap();
        host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(host.recv(&mut received).unwrap(), UDP_CAPACITY);
        assert_eq!(received, [7; UDP_CAPACITY]);
    }
    use crate::transport::link::{Link, UdpLink};

    #[tokio::test]
    async fn rejected_source_is_skipped_for_that_peer_on_the_same_socket() {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
        let info = enable(&socket).unwrap();
        let source = Ipv4Addr::LOCALHOST;
        let other_source = Ipv4Addr::new(192, 0, 2, 1);
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(peer) = receiver.local_addr().unwrap() else {
            unreachable!();
        };
        let other_peer = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 2), peer.port());

        let now = Instant::now;
        for (peer, code) in [peer, other_peer].into_iter().zip(platform::SOURCE_ERRORS) {
            let attempt = info.try_send_from(peer, source, now, || {
                Err(io::Error::from_raw_os_error(code))
            });
            assert_eq!(attempt.unwrap().unwrap_err().raw_os_error(), Some(code));
            assert!(info
                .try_send_from(peer, source, now, || panic!("repeated failed send"))
                .is_none());
            let transient = info.try_send_from(peer, other_source, now, || {
                Err(io::ErrorKind::WouldBlock.into())
            });
            assert_eq!(
                transient.unwrap().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            assert_eq!(
                info.try_send_from(peer, other_source, now, || Ok(1))
                    .unwrap()
                    .unwrap(),
                1
            );
        }

        socket.writable().await.unwrap();
        assert_eq!(
            try_send(&socket, &Some(info), Some(source), peer.into(), b"reply").unwrap(),
            5
        );
        let mut bytes = [0; 16];
        let n = tokio::time::timeout(Duration::from_secs(2), receiver.recv(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&bytes[..n], b"reply");
    }

    /// An adapter's address can go away for a moment and come back. The
    /// client expects answers from that address and no other.
    #[tokio::test]
    async fn a_rejected_source_is_used_again_once_it_works() {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
        let info = enable(&socket).unwrap();
        let source = Ipv4Addr::new(192, 0, 2, 1);
        let peer = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 2), 50000);
        let start = Instant::now();
        let refuse = || Err(io::Error::from_raw_os_error(platform::SOURCE_ERRORS[1]));
        let send_at = |after: Duration, send: &dyn Fn() -> io::Result<usize>| {
            info.try_send_from(peer, source, || start + after, send)
        };

        assert!(send_at(Duration::ZERO, &refuse).unwrap().is_err());
        let early = REJECTED_ROUTE_RETRY - Duration::from_millis(1);
        assert!(send_at(early, &|| Ok(1)).is_none());

        // Still gone: one send finds out, and the next ones skip it again.
        assert!(send_at(REJECTED_ROUTE_RETRY, &refuse).unwrap().is_err());
        assert!(send_at(REJECTED_ROUTE_RETRY + early, &|| Ok(1)).is_none());

        // A full socket buffer says nothing about the address.
        let back = REJECTED_ROUTE_RETRY * 2;
        let full = || Err(io::ErrorKind::WouldBlock.into());
        assert!(send_at(back, &full).unwrap().is_err());

        // Back: from here every send uses it, without looking at the clock.
        assert_eq!(send_at(back, &|| Ok(1)).unwrap().unwrap(), 1);
        for _ in 0..2 {
            let sent = info.try_send_from(peer, source, || panic!("read the clock"), || Ok(1));
            assert_eq!(sent.unwrap().unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn wildcard_udp_replies_from_the_received_destination() {
        let socket = super::super::bind_stream_socket((Ipv4Addr::UNSPECIFIED, 0).into()).unwrap();
        let socket = UdpSocket::from_std(socket).unwrap();
        let port = socket.local_addr().unwrap().port();
        // Linux makes all of 127/8 local. A plain send there would normally
        // use 127.0.0.1, so the test catches loss of source selection.
        // macOS and Windows need an explicitly configured second address.
        let host_ip = if cfg!(target_os = "linux") {
            Ipv4Addr::new(127, 0, 0, 2)
        } else {
            Ipv4Addr::LOCALHOST
        };
        let host_addr = SocketAddr::from((host_ip, port));
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        client.connect(host_addr).await.unwrap();

        // The first HELLO was queued before the stream or standby link started.
        client.send(b"hello").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), socket.peek_from(&mut [0; 16]))
            .await
            .unwrap()
            .unwrap();
        let mut host = UdpLink::new(socket);

        // Repeated reads exercise readiness rearming on the same socket.
        for queued in [true, false] {
            tokio::time::timeout(Duration::from_secs(2), async {
                if !queued {
                    client.send(b"hello").await.unwrap();
                }
                let (peer, datagram) = host.receive().await.unwrap();
                assert_eq!(peer.addr, Some(client.local_addr().unwrap()));
                assert_eq!(peer.local_ip, Some(host_ip));
                assert_eq!(datagram, b"hello");

                host.send(peer, b"reply").await.unwrap();
                let mut reply = [0; 16];
                let (len, sender) = client.recv_from(&mut reply).await.unwrap();
                assert_eq!(sender, host_addr);
                assert_eq!(&reply[..len], b"reply");
            })
            .await
            .unwrap();
        }
    }
}
