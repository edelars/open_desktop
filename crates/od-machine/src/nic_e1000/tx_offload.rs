//! 82540EM checksum descriptors (Intel 317453-006 rev. 4, §§3.3.3–3.3.7 and 3.6).
//! The checksum includes the existing field: the driver can supply its partial pseudo-header sum.

#[derive(Clone, Copy)]
pub(super) struct ChecksumRange {
    start: usize,
    offset: usize,
    end: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Context {
    ip: ChecksumRange,
    transport: ChecksumRange,
}

impl Context {
    pub(super) fn from_descriptor(d: &[u8; 16]) -> Self {
        let range = |base: usize| ChecksumRange {
            start: d[base] as usize,
            offset: d[base + 1] as usize,
            end: u16::from_le_bytes([d[base + 2], d[base + 3]]) as usize,
        };
        Self {
            ip: range(0),
            transport: range(4),
        }
    }

    pub(super) fn insert(self, frame: &mut [u8], options: u8) -> bool {
        // Calculate from the original bytes; the two offload units are independent.
        let ip = if options & 1 != 0 {
            checksum(frame, self.ip)
        } else {
            Some(None)
        };
        let transport = if options & 2 != 0 {
            checksum(frame, self.transport)
        } else {
            Some(None)
        };
        let (Some(ip), Some(transport)) = (ip, transport) else {
            return false;
        };
        for (range, value) in [(self.ip, ip), (self.transport, transport)] {
            if let Some(value) = value {
                frame[range.offset..range.offset + 2].copy_from_slice(&value.to_be_bytes());
            }
        }
        true
    }
}

/// TCP/IPv4 segmentation context, Intel 317453-006 rev. 4 §§3.3.6 and 3.5.
#[derive(Clone, Copy)]
pub(super) struct TsoContext {
    checksum: Context,
    payload_len: usize,
    header_len: usize,
    mss: usize,
    tcp_ipv4: bool,
}

impl TsoContext {
    pub(super) fn from_descriptor(d: &[u8; 16]) -> Self {
        Self {
            checksum: Context::from_descriptor(d),
            payload_len: usize::from(d[8])
                | (usize::from(d[9]) << 8)
                | (usize::from(d[10] & 15) << 16),
            header_len: usize::from(d[13]),
            mss: usize::from(u16::from_le_bytes([d[14], d[15]])),
            tcp_ipv4: d[11] & 3 == 3,
        }
    }
}

/// One completely DMA-copied segmentation request. No segment is emitted before validation.
pub(super) struct TsoPending {
    context: TsoContext,
    frame: Vec<u8>,
    sent: usize,
    segments: usize,
    options: u8,
}

impl TsoPending {
    pub(super) fn new(context: TsoContext, frame: Vec<u8>, options: u8) -> Option<Self> {
        let h = context.header_len;
        let ip = context.checksum.ip.start;
        let tcp = context.checksum.transport.start;
        if !context.tcp_ipv4
            || options & 3 != 3
            || h > 240
            || context.mss == 0
            || h.checked_add(context.mss)? > crate::net_backend::NET_MAX_FRAME
            || h.checked_add(context.payload_len)? != frame.len()
            || ip < 14
            || ip.checked_add(20)? > h
            || tcp.checked_add(20)? > h
            || frame.get(12..14)? != [0x08, 0x00]
            || frame[ip] >> 4 != 4
            || frame[ip + 9] != 6
            || ip + usize::from(frame[ip] & 15) * 4 != tcp
            || tcp + usize::from(frame[tcp + 12] >> 4) * 4 != h
            || frame[ip] & 15 < 5
            || frame[tcp + 12] >> 4 < 5
            || u16::from_be_bytes([frame[ip + 6], frame[ip + 7]]) & 0x3fff != 0
            || context.checksum.ip.offset != ip + 10
            || context.checksum.transport.offset != tcp + 16
        {
            return None;
        }
        let result = Self {
            context,
            frame,
            sent: 0,
            segments: 0,
            options,
        };
        // Check the final, shortest frame before sending the first: invalid offload offsets never
        // leave a partially transmitted packet on the backend.
        let remainder = result.context.payload_len % result.context.mss;
        let last_len = if result.context.payload_len == 0 {
            0
        } else if remainder == 0 {
            result.context.mss
        } else {
            remainder
        };
        result.make_segment(
            result.context.payload_len.saturating_sub(last_len),
            0,
            last_len,
        )?;
        Some(result)
    }

    fn make_segment(&self, start: usize, ordinal: usize, len: usize) -> Option<Vec<u8>> {
        let c = self.context;
        let h = c.header_len;
        let ip = c.checksum.ip.start;
        let tcp = c.checksum.transport.start;
        let mut frame = Vec::with_capacity(h + len);
        frame.extend_from_slice(&self.frame[..h]);
        frame.extend_from_slice(self.frame.get(h + start..h + start + len)?);
        let ip_len = u16::try_from(h + len - ip).ok()?;
        frame[ip + 2..ip + 4].copy_from_slice(&ip_len.to_be_bytes());
        let id = u16::from_be_bytes([frame[ip + 4], frame[ip + 5]]).wrapping_add(ordinal as u16);
        frame[ip + 4..ip + 6].copy_from_slice(&id.to_be_bytes());
        let seq =
            u32::from_be_bytes(frame[tcp + 4..tcp + 8].try_into().ok()?).wrapping_add(start as u32);
        frame[tcp + 4..tcp + 8].copy_from_slice(&seq.to_be_bytes());
        if start + len < c.payload_len {
            frame[tcp + 13] &= !(0x01 | 0x08);
        }
        // The driver's partial pseudo-header checksum excludes TCP length for TSO.
        let offset = c.checksum.transport.offset;
        let seed = u32::from(u16::from_be_bytes([frame[offset], frame[offset + 1]]));
        let mut sum = seed + u32::try_from(h + len - tcp).ok()?;
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        frame[offset..offset + 2].copy_from_slice(&(sum as u16).to_be_bytes());
        c.checksum.insert(&mut frame, self.options).then_some(frame)
    }

    pub(super) fn next(&mut self) -> Option<Vec<u8>> {
        if self.segments != 0 && self.sent == self.context.payload_len {
            return None;
        }
        let len = (self.context.payload_len - self.sent).min(self.context.mss);
        let frame = self.make_segment(self.sent, self.segments, len)?;
        self.sent += len;
        self.segments += 1;
        Some(frame)
    }

    pub(super) fn complete(&self) -> bool {
        self.segments != 0 && self.sent == self.context.payload_len
    }
}

#[derive(Clone, Copy)]
pub(super) enum Packet {
    Legacy { start: usize },
    Extended { options: u8, segmentation: bool },
}

pub(super) fn legacy_insert(frame: &mut [u8], start: usize, offset: usize) {
    let range = ChecksumRange {
        start,
        offset,
        end: 0,
    };
    // Legacy IC is ignored when CSS or CSO is outside the packet (§3.3.3.1).
    if let Some(Some(value)) = checksum(frame, range) {
        frame[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
    }
}

/// None means an invalid range; Some(None) is reserved for disabled calculations.
fn checksum(frame: &[u8], range: ChecksumRange) -> Option<Option<u16>> {
    let end = if range.end == 0 {
        frame.len().checked_sub(1)?
    } else {
        range.end
    };
    if range.start > end || end >= frame.len() || range.offset.checked_add(2)? > frame.len() {
        return None;
    }
    let bytes = &frame[range.start..=end];
    let mut sum = 0u32;
    for chunk in bytes.chunks(2) {
        sum += u32::from(chunk[0]) << 8;
        if chunk.len() == 2 {
            sum += u32::from(chunk[1]);
        }
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    Some(Some(!(sum as u16)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tso_fixture(payload: usize, mss: usize) -> (TsoContext, Vec<u8>) {
        let mut d = [0u8; 16];
        d[0..8].copy_from_slice(&[14, 24, 33, 0, 34, 50, 0, 0]);
        d[8] = payload as u8;
        d[9] = (payload >> 8) as u8;
        d[10] = ((payload >> 16) & 15) as u8;
        d[11] = 0x27;
        d[13] = 54;
        d[14..16].copy_from_slice(&(mss as u16).to_le_bytes());
        let mut frame = vec![0; 54 + payload];
        frame[12..14].copy_from_slice(&[8, 0]);
        frame[14] = 0x45;
        frame[18..20].copy_from_slice(&0xffffu16.to_be_bytes());
        frame[22] = 64;
        frame[23] = 6;
        frame[26..34].copy_from_slice(&[10, 0, 0, 1, 10, 0, 0, 2]);
        frame[38..42].copy_from_slice(&0xfffffffdu32.to_be_bytes());
        frame[46] = 0x50;
        frame[47] = 0x19; // ACK, PSH, FIN
        // Raw one's-complement sum of the IPv4 pseudo-header, excluding TCP length.
        frame[50..52].copy_from_slice(&0x1409u16.to_be_bytes());
        for (i, byte) in frame[54..].iter_mut().enumerate() {
            *byte = i as u8;
        }
        (TsoContext::from_descriptor(&d), frame)
    }

    #[test]
    fn tso_segments_update_headers_and_checksums() {
        let (context, frame) = tso_fixture(7, 3);
        let mut pending = TsoPending::new(context, frame, 3).unwrap();
        let frames: Vec<_> = std::iter::from_fn(|| pending.next()).collect();
        assert_eq!(
            frames.iter().map(Vec::len).collect::<Vec<_>>(),
            [57, 57, 55]
        );
        assert_eq!(
            frames
                .iter()
                .map(|f| u16::from_be_bytes([f[18], f[19]]))
                .collect::<Vec<_>>(),
            [65535, 0, 1]
        );
        assert_eq!(
            frames
                .iter()
                .map(|f| u32::from_be_bytes(f[38..42].try_into().unwrap()))
                .collect::<Vec<_>>(),
            [0xffff_fffd, 0, 3]
        );
        assert_eq!(
            frames.iter().map(|f| f[47] & 9).collect::<Vec<_>>(),
            [0, 0, 9]
        );
        for frame in frames {
            let ip = ChecksumRange {
                start: 14,
                offset: 24,
                end: 33,
            };
            assert_eq!(checksum(&frame, ip), Some(Some(0)));
            let mut pseudo = vec![0u8; 12];
            pseudo[..8].copy_from_slice(&frame[26..34]);
            pseudo[9] = 6;
            pseudo[10..12].copy_from_slice(&((frame.len() - 34) as u16).to_be_bytes());
            pseudo.extend_from_slice(&frame[34..]);
            let tcp = ChecksumRange {
                start: 0,
                offset: 0,
                end: 0,
            };
            assert_eq!(checksum(&pseudo, tcp), Some(Some(0)));
        }
    }

    #[test]
    fn tso_validates_bounds_and_single_segment() {
        let (context, frame) = tso_fixture(3, 3);
        let mut pending = TsoPending::new(context, frame, 3).unwrap();
        assert_eq!(pending.next().unwrap()[47] & 9, 9);
        assert!(pending.next().is_none());
        let (bad_mss, frame) = tso_fixture(3, 0);
        assert!(TsoPending::new(bad_mss, frame, 3).is_none());
        let (too_big, frame) = tso_fixture(3, 1500);
        assert!(TsoPending::new(too_big, frame, 3).is_none());
        let (context, mut frame) = tso_fixture(3, 3);
        frame.pop();
        assert!(TsoPending::new(context, frame, 3).is_none());
    }

    #[test]
    fn checksum_includes_seed_and_odd_final_byte() {
        let mut frame = [0x12, 0x34, 0xab, 0xcd, 0x01];
        legacy_insert(&mut frame, 0, 2);
        assert_eq!(frame, [0x12, 0x34, 0x40, 0xfe, 0x01]);
    }

    #[test]
    fn context_bounds_and_end_of_packet_are_checked() {
        let mut descriptor = [0u8; 16];
        descriptor[0] = 1;
        descriptor[1] = 2;
        descriptor[4] = 4;
        descriptor[5] = 5;
        descriptor[6] = 7;
        let context = Context::from_descriptor(&descriptor);
        let mut frame = [1u8; 8];
        assert!(context.insert(&mut frame, 3));
        let before = frame;
        assert!(!context.insert(&mut frame[..6], 3));
        assert_eq!(frame, before);
    }
}
