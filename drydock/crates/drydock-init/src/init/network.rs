//! `lo` up, and a dummy device with default IPv4 and IPv6 routes, over
//! rtnetlink. The guest has no network device: a connect to a non-loopback
//! address fails with ENETUNREACH before any packet exists unless a route
//! covers it, so without these routes no connection reaches the agent's nft
//! redirect. The dummy device discards what is sent to it, and the redirect
//! rewrites every captured packet to loopback first, so it carries nothing.
use netlink_packet_core::{NLM_F_ACK, NLM_F_CREATE, NLM_F_EXCL, NLM_F_REQUEST, NetlinkHeader, NetlinkMessage, NetlinkPayload};
use netlink_packet_route::{
    AddressFamily, RouteNetlinkMessage,
    address::{AddressAttribute, AddressHeaderFlags, AddressMessage, AddressScope},
    link::{InfoKind, LinkAttribute, LinkFlags, LinkInfo, LinkMessage},
    route::{RouteAttribute, RouteHeader, RouteMessage, RouteProtocol, RouteScope, RouteType},
};
use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_ROUTE};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// The dummy device's name.
const DUMMY: &str = "drydock0";
/// Addresses for the dummy device, so that a connect has a source address to
/// choose: from the documentation ranges (RFC 5737, RFC 3849), which reach
/// nothing, outside the agent's fake DNS range 198.18.0.0/15.
const DUMMY_V4: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const DUMMY_V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);

struct Rtnetlink {
    socket: Socket,
    sequence: u32,
}

impl Rtnetlink {
    fn open() -> io::Result<Self> {
        let mut socket = Socket::new(NETLINK_ROUTE)?;
        socket.bind_auto()?;
        socket.connect(&SocketAddr::new(0, 0))?;
        Ok(Self { socket, sequence: 0 })
    }

    /// Sends one request and waits for the kernel's acknowledgement.
    fn request(&mut self, message: RouteNetlinkMessage, flags: u16) -> io::Result<()> {
        self.sequence += 1;
        let mut header = NetlinkHeader::default();
        header.flags = NLM_F_REQUEST | NLM_F_ACK | flags;
        header.sequence_number = self.sequence;
        let mut packet = NetlinkMessage::new(header, NetlinkPayload::from(message));
        packet.finalize();
        let mut buffer = vec![0; packet.buffer_len()];
        packet.serialize(&mut buffer);
        self.socket.send(&buffer, 0)?;
        let mut reply = Vec::with_capacity(8192);
        loop {
            reply.clear();
            let size = self.socket.recv(&mut reply, 0)?;
            let mut offset = 0;
            while offset < size {
                let answer = NetlinkMessage::<RouteNetlinkMessage>::deserialize(&reply[offset..size])
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                let length = answer.header.length as usize;
                if answer.header.sequence_number == self.sequence
                    && let NetlinkPayload::Error(error) = answer.payload
                {
                    // An acknowledgement is an error message with no code.
                    return match error.code {
                        None => Ok(()),
                        Some(code) => Err(io::Error::from_raw_os_error(-code.get())),
                    };
                }
                if length == 0 {
                    break;
                }
                offset += (length + 3) & !3;
            }
        }
    }

    fn up(&mut self, index: u32) -> io::Result<()> {
        let mut link = LinkMessage::default();
        link.header.index = index;
        link.header.flags = LinkFlags::Up;
        link.header.change_mask = LinkFlags::Up;
        self.request(RouteNetlinkMessage::SetLink(link), 0)
    }

    fn address(&mut self, index: u32, address: IpAddr) -> io::Result<()> {
        let mut message = AddressMessage::default();
        message.header.family = family(address);
        message.header.prefix_len = if address.is_ipv4() { 32 } else { 128 };
        // No duplicate address detection: nothing else is on the device.
        message.header.flags = AddressHeaderFlags::Nodad;
        message.header.scope = AddressScope::Universe;
        message.header.index = index;
        message.attributes = vec![AddressAttribute::Local(address), AddressAttribute::Address(address)];
        self.request(RouteNetlinkMessage::NewAddress(message), NLM_F_CREATE | NLM_F_EXCL)
    }

    /// A default route through the device, with no gateway.
    fn default_route(&mut self, index: u32, v6: bool) -> io::Result<()> {
        let mut route = RouteMessage::default();
        route.header.address_family = if v6 { AddressFamily::Inet6 } else { AddressFamily::Inet };
        route.header.destination_prefix_length = 0;
        route.header.table = RouteHeader::RT_TABLE_MAIN;
        route.header.protocol = RouteProtocol::Boot;
        route.header.scope = RouteScope::Link;
        route.header.kind = RouteType::Unicast;
        route.attributes = vec![RouteAttribute::Oif(index)];
        self.request(RouteNetlinkMessage::NewRoute(route), NLM_F_CREATE | NLM_F_EXCL)
    }
}

fn family(address: IpAddr) -> AddressFamily {
    if address.is_ipv4() { AddressFamily::Inet } else { AddressFamily::Inet6 }
}

fn index(name: &str) -> io::Result<u32> {
    let name = std::ffi::CString::new(name).map_err(io::Error::other)?;
    // SAFETY: a NUL-terminated name, read only.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        index => Ok(index),
    }
}

pub fn configure() -> io::Result<()> {
    let mut netlink = Rtnetlink::open()?;
    netlink.up(index("lo")?)?;
    let mut dummy = LinkMessage::default();
    dummy.attributes = vec![LinkAttribute::IfName(DUMMY.into()), LinkAttribute::LinkInfo(vec![LinkInfo::Kind(InfoKind::Dummy)])];
    netlink.request(RouteNetlinkMessage::NewLink(dummy), NLM_F_CREATE | NLM_F_EXCL)?;
    let dummy = index(DUMMY)?;
    netlink.up(dummy)?;
    netlink.address(dummy, DUMMY_V4.into())?;
    netlink.address(dummy, DUMMY_V6.into())?;
    netlink.default_route(dummy, false)?;
    netlink.default_route(dummy, true)
}
