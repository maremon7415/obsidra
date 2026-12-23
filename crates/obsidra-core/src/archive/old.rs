//! Two small decompressors: lz4, and the `.Z` files of the old `compress`.

use super::*;

fn wrong() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn u32_at(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().expect("four bytes"))
}

/// XXH32, with which lz4 checks its contents.
#[derive(Clone, Default)]
struct Sum {
    lanes: [u32; 4],
    rest: Vec<u8>,
    len: u64,
}

impl Sum {
    const P: [u32; 5] = [0x9e37_79b1, 0x85eb_ca77, 0xc2b2_ae3d, 0x27d4_eb2f, 0x1656_67b1];

    fn new() -> Self {
        Sum { lanes: [Self::P[0].wrapping_add(Self::P[1]), Self::P[1], 0, 0u32.wrapping_sub(Self::P[0])], ..Sum::default() }
    }

    fn add(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len() as u64;
        if !self.rest.is_empty() {
            let n = bytes.len().min(16 - self.rest.len());
            self.rest.extend(&bytes[..n]);
            bytes = &bytes[n..];
            if self.rest.len() < 16 {
                return;
            }
            let full = std::mem::take(&mut self.rest);
            self.blocks(&full);
        }
        let whole = bytes.len() / 16 * 16;
        self.blocks(&bytes[..whole]);
        self.rest.extend(&bytes[whole..]);
    }

    fn blocks(&mut self, bytes: &[u8]) {
        for block in bytes.chunks_exact(16) {
            for (lane, four) in self.lanes.iter_mut().zip(block.chunks_exact(4)) {
                *lane = lane.wrapping_add(u32_at(four).wrapping_mul(Self::P[1])).rotate_left(13).wrapping_mul(Self::P[0]);
            }
        }
    }

    fn end(&self) -> u32 {
        let l = self.lanes;
        let mut h = if self.len < 16 { Self::P[4] } else { l[0].rotate_left(1).wrapping_add(l[1].rotate_left(7)).wrapping_add(l[2].rotate_left(12)).wrapping_add(l[3].rotate_left(18)) };
        h = h.wrapping_add(self.len as u32);
        let fours = self.rest.chunks_exact(4);
        let ones = fours.remainder();
        for four in fours {
            h = h.wrapping_add(u32_at(four).wrapping_mul(Self::P[2])).rotate_left(17).wrapping_mul(Self::P[3]);
        }
        for &one in ones {
            h = h.wrapping_add(u32::from(one).wrapping_mul(Self::P[4])).rotate_left(11).wrapping_mul(Self::P[0]);
        }
        h = (h ^ h >> 15).wrapping_mul(Self::P[1]);
        h = (h ^ h >> 13).wrapping_mul(Self::P[2]);
        h ^ h >> 16
    }

    fn of(bytes: &[u8]) -> u32 {
        let mut s = Sum::new();
        s.add(bytes);
        s.end()
    }
}

/// How far back an lz4 block may point.
const BACK: usize = 64 << 10;

#[derive(Default)]
struct Frame {
    legacy: bool,
    each_block_checked: bool,
    sum: Option<Sum>,
    most: usize,
}

pub(super) struct Lz4<R> {
    from: R,
    frame: Option<Frame>,
    packed: Vec<u8>,
    /// What came out last, behind up to 64 KB from before it.
    out: Vec<u8>,
    at: usize,
}

impl<R: Read> Lz4<R> {
    pub fn new(from: R) -> Self {
        Lz4 { from, frame: None, packed: vec![], out: vec![], at: 0 }
    }

    fn word(&mut self) -> io::Result<u32> {
        let mut b = [0; 4];
        self.from.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    /// The next frame. False at the end of the file.
    fn begin(&mut self, magic: u32) -> io::Result<bool> {
        self.out.clear();
        self.at = 0;
        match magic {
            0x184d_2204 => {
                let mut b = [0; 15];
                self.from.read_exact(&mut b[..2])?;
                let flags = b[0];
                let more = if flags & 8 != 0 { 8 } else { 0 } + if flags & 1 != 0 { 4 } else { 0 };
                self.from.read_exact(&mut b[2..3 + more])?;
                // Frames that need a dictionary of their own are not for files.
                if flags >> 6 != 1 || flags & 1 != 0 || (Sum::of(&b[..2 + more]) >> 8) as u8 != b[2 + more] {
                    return Err(wrong());
                }
                let most = match b[1] >> 4 & 7 { n @ 4..=7 => 1 << (8 + 2 * n), _ => return Err(wrong()) };
                self.frame = Some(Frame { legacy: false, each_block_checked: flags & 16 != 0, sum: (flags & 4 != 0).then(Sum::new), most });
            }
            0x184c_2102 => self.frame = Some(Frame { legacy: true, most: 8 << 20, ..Frame::default() }),
            // Something for other programs, to be skipped.
            0x184d_2a50..=0x184d_2a5f => {
                let len = u64::from(self.word()?);
                io::copy(&mut self.from.by_ref().take(len), &mut io::sink())?;
            }
            _ => return Err(wrong()),
        }
        Ok(true)
    }

    /// The first word after a frame, if there is one.
    fn next_word(&mut self) -> io::Result<Option<u32>> {
        let mut b = [0; 4];
        let mut have = 0;
        while have < 4 {
            match self.from.read(&mut b[have..])? {
                0 if have == 0 => return Ok(None),
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => have += n,
            }
        }
        Ok(Some(u32::from_le_bytes(b)))
    }

    /// Unpacks the next block. False when there is none.
    fn more(&mut self) -> io::Result<bool> {
        loop {
            let Some(frame) = &self.frame else {
                match self.next_word()? {
                    Some(magic) => self.begin(magic)?,
                    None => return Ok(false),
                };
                continue;
            };
            let (legacy, checked, most) = (frame.legacy, frame.each_block_checked, frame.most);
            let size = if legacy {
                match self.next_word()? {
                    None => return Ok(false),
                    Some(magic @ (0x184d_2204 | 0x184c_2102)) => {
                        self.begin(magic)?;
                        continue;
                    }
                    Some(size) => size,
                }
            } else {
                self.word()?
            };
            if size == 0 && !legacy {
                if let Some(sum) = self.frame.take().and_then(|f| f.sum)
                    && self.word()? != sum.end()
                {
                    return Err(wrong());
                }
                continue;
            }
            let (stored, len) = (!legacy && size >> 31 == 1, if legacy { size } else { size & 0x7fff_ffff } as usize);
            if len > most + most / 255 + 16 {
                return Err(wrong());
            }
            self.packed.resize(len, 0);
            self.from.read_exact(&mut self.packed)?;
            if checked && self.word()? != Sum::of(&self.packed) {
                return Err(wrong());
            }
            let keep = self.out.len().saturating_sub(BACK);
            self.out.drain(..keep);
            self.at = self.out.len();
            if stored {
                self.out.extend(&self.packed);
            } else {
                block(&self.packed, &mut self.out, self.at + most)?;
            }
            if let Some(sum) = self.frame.as_mut().and_then(|f| f.sum.as_mut()) {
                sum.add(&self.out[self.at..]);
            }
            if self.at < self.out.len() {
                return Ok(true);
            }
        }
    }
}

/// One lz4 block, added to `out`, which may not grow beyond `most`.
fn block(packed: &[u8], out: &mut Vec<u8>, most: usize) -> io::Result<()> {
    let mut at = 0;
    let length = |at: &mut usize, start: usize| -> io::Result<usize> {
        let mut len = start;
        if start == 15 {
            loop {
                let b = *packed.get(*at).ok_or_else(wrong)?;
                *at += 1;
                len += usize::from(b);
                if b < 255 {
                    break;
                }
            }
        }
        Ok(len)
    };
    while at < packed.len() {
        let token = packed[at];
        at += 1;
        let plain = length(&mut at, usize::from(token >> 4))?;
        let bytes = packed.get(at..at.checked_add(plain).ok_or_else(wrong)?).ok_or_else(wrong)?;
        if out.len() + plain > most {
            return Err(wrong());
        }
        out.extend_from_slice(bytes);
        at += plain;
        if at == packed.len() {
            return Ok(());
        }
        let back = usize::from(u16::from_le_bytes(packed.get(at..at + 2).ok_or_else(wrong)?.try_into().expect("two bytes")));
        at += 2;
        let len = length(&mut at, usize::from(token & 15))? + 4;
        if back == 0 || back > out.len() || out.len() + len > most {
            return Err(wrong());
        }
        // The copy may run into what it writes itself.
        let mut left = len;
        while left > 0 {
            let start = out.len() - back;
            let n = left.min(back);
            out.extend_from_within(start..start + n);
            left -= n;
        }
    }
    Ok(())
}

impl<R: Read> Read for Lz4<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || (self.at == self.out.len() && !self.more()?) {
            return Ok(0);
        }
        let n = buf.len().min(self.out.len() - self.at);
        buf[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// LZW as `compress` writes it.
pub(super) struct Lzw<R> {
    from: R,
    most_bits: u32,
    /// Whether code 256 empties the table.
    clears: bool,
    bits: u32,
    /// Codes come in groups of eight, which fill as many bytes as each has bits.
    group: Vec<u8>,
    in_group: u32,
    before: Vec<u16>,
    last: Vec<u8>,
    free: usize,
    old: Option<(usize, u8)>,
    /// What one code stands for, back to front.
    out: Vec<u8>,
}

impl<R: Read> Lzw<R> {
    pub fn new(mut from: R) -> io::Result<Self> {
        let mut head = [0; 3];
        from.read_exact(&mut head)?;
        let most_bits = u32::from(head[2] & 31);
        if head[..2] != [0x1f, 0x9d] || !(9..=16).contains(&most_bits) {
            return Err(wrong());
        }
        let clears = head[2] & 0x80 != 0;
        let size = 1 << most_bits;
        let last = (0..size).map(|n| if n < 256 { n as u8 } else { 0 }).collect();
        Ok(Lzw { from, most_bits, clears, bits: 9, group: vec![], in_group: 0, before: vec![0; size], last, free: if clears { 257 } else { 256 }, old: None, out: vec![] })
    }

    fn code(&mut self) -> io::Result<Option<usize>> {
        if self.free > (1 << self.bits) - 1 && self.bits < self.most_bits {
            self.bits += 1;
            self.group.clear();
        }
        if (self.in_group + 1) * self.bits > self.group.len() as u32 * 8 || self.group.is_empty() {
            self.group.clear();
            self.from.by_ref().take(u64::from(self.bits)).read_to_end(&mut self.group)?;
            self.in_group = 0;
            if (self.group.len() as u32) * 8 < self.bits {
                return Ok(None);
            }
        }
        let at = self.in_group * self.bits;
        self.in_group += 1;
        let three = (0..3).map(|n| u32::from(self.group.get(at as usize / 8 + n).copied().unwrap_or(0)) << (8 * n)).sum::<u32>();
        Ok(Some((three >> (at % 8)) as usize & ((1 << self.bits) - 1)))
    }
}

impl<R: Read> Read for Lzw<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            if let Some(b) = self.out.pop() {
                buf[done] = b;
                done += 1;
                continue;
            }
            let Some(code) = self.code()? else { break };
            if code == 256 && self.clears {
                // The next code adds an entry that nothing ever names.
                (self.free, self.bits) = (256, 9);
                self.group.clear();
                continue;
            }
            let Some((old, first)) = self.old else {
                if code > 255 {
                    return Err(wrong());
                }
                self.old = Some((code, code as u8));
                self.out.push(code as u8);
                continue;
            };
            let mut at = code;
            if code >= self.free {
                if code > self.free {
                    return Err(wrong());
                }
                self.out.push(first);
                at = old;
            }
            while at > 255 {
                self.out.push(self.last[at]);
                // Each entry points to an older one, so this ends.
                at = usize::from(self.before[at]);
            }
            self.out.push(at as u8);
            if self.free < 1 << self.most_bits {
                (self.before[self.free], self.last[self.free]) = (old as u16, at as u8);
                self.free += 1;
            }
            self.old = Some((code, at as u8));
        }
        Ok(done)
    }
}

