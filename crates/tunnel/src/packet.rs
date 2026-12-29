//! The few IP header fields the tunnel needs.

use std::net::IpAddr;

pub(crate) struct IpPacket<'a> {
    pub source: IpAddr,
    pub destination: IpAddr,
    /// The packet, cut to the length its own header states.
    pub bytes: &'a [u8],
}

/// Returns `None` unless `data` starts with one complete IPv4 or IPv6 packet.
pub(crate) fn parse(data: &[u8]) -> Option<IpPacket<'_>> {
    let (source, destination, header_len, total_len) = match data.first()? >> 4 {
        4 => (
            IpAddr::from(field::<4>(data, 12)?),
            IpAddr::from(field::<4>(data, 16)?),
            20,
            usize::from(u16::from_be_bytes(field(data, 2)?)),
        ),
        6 => (
            IpAddr::from(field::<16>(data, 8)?),
            IpAddr::from(field::<16>(data, 24)?),
            40,
            40 + usize::from(u16::from_be_bytes(field(data, 4)?)),
        ),
        _ => return None,
    };
    let bytes = data.get(..total_len).filter(|b| b.len() >= header_len)?;
    Some(IpPacket {
        source,
        destination,
        bytes,
    })
}

fn field<const N: usize>(data: &[u8], offset: usize) -> Option<[u8; N]> {
    data.get(offset..offset + N)?.try_into().ok()
}
