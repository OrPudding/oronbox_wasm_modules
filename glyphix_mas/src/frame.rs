use std::collections::BTreeMap;

pub const LIMIT: usize = 20_000;
pub const NORMAL: u8 = 20;
pub const ALTERNATE: u8 = 16;
pub const REPLY: u8 = 64;

pub struct Frame<'a> {
    pub id: u8,
    pub flag: u8,
    pub body: &'a [u8],
}

pub(super) fn crc(bytes: &[u8]) -> u16 {
    let mut value = 0xffffu16;
    for b in bytes {
        value ^= *b as u16;
        for _ in 0..8 {
            value = (value >> 1) ^ if value & 1 != 0 { 0xa001 } else { 0 };
        }
    }
    value
}

pub fn parse(packet: &[u8]) -> Option<Frame<'_>> {
    let n = packet.len();
    if !(13..=LIMIT).contains(&n)
        || packet[0] != 252
        || packet[n - 1] != 207
        || packet[1..3] != (n as u16).to_be_bytes()
        || packet[4..8] != [0, 1, 1, 0]
        || packet[n - 3..n - 1] != crc(&packet[1..n - 3]).to_be_bytes()
    {
        return None;
    }
    Some(Frame {
        id: packet[8],
        flag: packet[9],
        body: &packet[10..n - 3],
    })
}

#[derive(Default)]
pub struct Link {
    seq: u8,
    next: u8,
    pub pending: BTreeMap<u8, Ticket>,
}
pub struct Ticket {
    pub token: u32,
    pub op: String,
    pub flag: u8,
}
impl Link {
    pub fn finish(&mut self, token: u32) {
        self.pending.retain(|_, v| v.token != token);
    }
    pub fn request(
        &mut self,
        token: u32,
        op: &str,
        method: &str,
        flag: u8,
        data: &[u8],
    ) -> Option<Vec<u8>> {
        if flag != 4 && self.pending.len() >= 16 {
            return None;
        }
        while self.pending.contains_key(&self.next) {
            self.next = self.next.wrapping_add(1);
        }
        let id = self.next;
        let result = self.packet(id, flag, &[method.as_bytes(), &[0, 1], data])?;
        self.next = self.next.wrapping_add(1);
        if flag != 4 {
            self.pending.insert(
                id,
                Ticket {
                    token,
                    op: op.to_owned(),
                    flag,
                },
            );
        }
        Some(result)
    }
    pub fn reply(&mut self, id: u8, data: &[u8]) -> Option<Vec<u8>> {
        self.packet(id, REPLY, &[data])
    }
    fn packet(&mut self, id: u8, flag: u8, parts: &[&[u8]]) -> Option<Vec<u8>> {
        let n = 13 + parts.iter().map(|b| b.len()).sum::<usize>();
        if n > LIMIT {
            return None;
        }
        self.seq = self.seq.wrapping_add(1);
        let mut out = Vec::with_capacity(n);
        out.push(252);
        out.extend((n as u16).to_be_bytes());
        out.extend([self.seq, 0, 1, 0, 1, id, flag]);
        for part in parts {
            out.extend_from_slice(part)
        }
        out.extend(crc(&out[1..]).to_be_bytes());
        out.push(207);
        Some(out)
    }
}
