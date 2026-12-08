//! Pure-Rust ZIP archive reader/writer (Store + Deflate RFC 1951 + CRC32).
//! Replaces external PowerShell `Compress-Archive` / `Expand-Archive` calls across AuraOS.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u32,
    bit_cnt: u8,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn write_bits_lsb(&mut self, val: u32, len: u8) {
        self.bit_buf |= val << self.bit_cnt;
        self.bit_cnt += len;
        while self.bit_cnt >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_cnt -= 8;
        }
    }

    fn write_huffman_msb(&mut self, code: u16, len: u8) {
        let mut rev = 0u32;
        for i in 0..len {
            if ((code >> (len - 1 - i)) & 1) != 0 {
                rev |= 1 << i;
            }
        }
        self.write_bits_lsb(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_cnt > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
        }
        self.out
    }
}

fn write_fixed_literal(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_huffman_msb(0x30 + sym, 8),
        144..=255 => bw.write_huffman_msb(0x190 + (sym - 144), 9),
        256..=279 => bw.write_huffman_msb(sym - 256, 7),
        280..=287 => bw.write_huffman_msb(0xC0 + (sym - 280), 8),
        _ => {}
    }
}

fn encode_length(bw: &mut BitWriter, length: usize) {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    for i in (0..29).rev() {
        if length >= LEN_BASE[i] as usize {
            write_fixed_literal(bw, 257 + i as u16);
            if LEN_EXTRA[i] > 0 {
                bw.write_bits_lsb((length - LEN_BASE[i] as usize) as u32, LEN_EXTRA[i]);
            }
            return;
        }
    }
}

fn encode_dist(bw: &mut BitWriter, dist: usize) {
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    for i in (0..30).rev() {
        if dist >= DIST_BASE[i] as usize {
            bw.write_huffman_msb(i as u16, 5);
            if DIST_EXTRA[i] > 0 {
                bw.write_bits_lsb((dist - DIST_BASE[i] as usize) as u32, DIST_EXTRA[i]);
            }
            return;
        }
    }
}

fn deflate_fixed_lz77(data: &[u8]) -> Vec<u8> {
    const HASH_BITS: usize = 15;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    const WIN_MASK: usize = 0x7FFF;

    let mut bw = BitWriter::new(data.len() / 2 + 64);
    bw.write_bits_lsb(1, 1); // BFINAL = 1
    bw.write_bits_lsb(1, 2); // BTYPE = 1 (Fixed Huffman)

    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; 32768];
    let mut pos = 0usize;

    let hash3 = |b: &[u8], i: usize| -> usize {
        (((b[i] as usize) << 10) ^ ((b[i + 1] as usize) << 5) ^ (b[i + 2] as usize))
            & (HASH_SIZE - 1)
    };

    while pos < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        if pos + 3 <= data.len() {
            let h = hash3(data, pos);
            let mut cand = head[h];
            prev[pos & WIN_MASK] = cand;
            head[h] = pos as u32;

            let mut steps = 0usize;
            while cand != u32::MAX && steps < 16 {
                let c_pos = cand as usize;
                let dist = pos - c_pos;
                if dist == 0 || dist > 32768 {
                    break;
                }
                let max_m = (data.len() - pos).min(258);
                if max_m > best_len
                    && data[c_pos] == data[pos]
                    && data[c_pos + best_len] == data[pos + best_len]
                {
                    let mut l = 0usize;
                    while l < max_m && data[c_pos + l] == data[pos + l] {
                        l += 1;
                    }
                    if l >= 3 && l > best_len {
                        best_len = l;
                        best_dist = dist;
                        if l == 258 {
                            break;
                        }
                    }
                }
                cand = prev[c_pos & WIN_MASK];
                steps += 1;
            }
        }

        if best_len >= 3 {
            encode_length(&mut bw, best_len);
            encode_dist(&mut bw, best_dist);
            let end = (pos + best_len).min(data.len());
            pos += 1;
            while pos < end {
                if pos + 3 <= data.len() {
                    let h = hash3(data, pos);
                    prev[pos & WIN_MASK] = head[h];
                    head[h] = pos as u32;
                }
                pos += 1;
            }
        } else {
            write_fixed_literal(&mut bw, data[pos] as u16);
            pos += 1;
        }
    }

    write_fixed_literal(&mut bw, 256); // EOB
    bw.finish()
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_cnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn read_bits(&mut self, n: u8) -> Result<u32, String> {
        while self.bit_cnt < n {
            if self.pos >= self.data.len() {
                return Err("Unexpected end of deflate stream".into());
            }
            self.bit_buf |= (self.data[self.pos] as u32) << self.bit_cnt;
            self.pos += 1;
            self.bit_cnt += 8;
        }
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop = self.bit_cnt & 7;
        self.bit_buf >>= drop;
        self.bit_cnt -= drop;
    }

    fn read_u16_aligned(&mut self) -> Result<u16, String> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }
}

struct HuffmanTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= counts.len() {
                return Err("Invalid Huffman code length".into());
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..16 {
            offsets[bits] = total;
            total = total.saturating_add(counts[bits]);
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                offsets[len as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("Invalid Huffman symbol".into())
    }
}

fn fixed_trees() -> (HuffmanTree, HuffmanTree) {
    let mut lit_lens = vec![0u8; 288];
    for l in &mut lit_lens[0..=143] {
        *l = 8;
    }
    for l in &mut lit_lens[144..=255] {
        *l = 9;
    }
    for l in &mut lit_lens[256..=279] {
        *l = 7;
    }
    for l in &mut lit_lens[280..=287] {
        *l = 8;
    }
    let dist_lens = vec![5u8; 32];
    (
        HuffmanTree::from_lengths(&lit_lens).unwrap(),
        HuffmanTree::from_lengths(&dist_lens).unwrap(),
    )
}

fn inflate_deflate(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let mut out = Vec::with_capacity(expected_len);
    let mut br = BitReader::new(src);
    let (fixed_lit, fixed_dist) = fixed_trees();

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        if btype == 0 {
            let len = br.read_u16_aligned()? as usize;
            let nlen = br.read_u16_aligned()?;
            if len as u16 != !nlen {
                return Err("Corrupt stored deflate block".into());
            }
            if br.pos + len > br.data.len() {
                return Err("Truncated stored deflate block".into());
            }
            out.extend_from_slice(&br.data[br.pos..br.pos + len]);
            br.pos += len;
        } else if btype == 1 || btype == 2 {
            let dyn_trees;
            let (lit_tree, dist_tree) = if btype == 1 {
                (&fixed_lit, &fixed_dist)
            } else {
                let hlit = br.read_bits(5)? as usize + 257;
                let hdist = br.read_bits(5)? as usize + 1;
                let hclen = br.read_bits(4)? as usize + 4;
                let mut cl_lens = [0u8; 19];
                for i in 0..hclen {
                    cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                }
                let cl_tree = HuffmanTree::from_lengths(&cl_lens)?;
                let mut all_lens = Vec::with_capacity(hlit + hdist);
                while all_lens.len() < hlit + hdist {
                    let sym = cl_tree.decode(&mut br)?;
                    match sym {
                        0..=15 => all_lens.push(sym as u8),
                        16 => {
                            let prev = *all_lens.last().ok_or("Invalid repeat code 16")?;
                            let rep = br.read_bits(2)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, prev);
                        }
                        17 => {
                            let rep = br.read_bits(3)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        18 => {
                            let rep = br.read_bits(7)? as usize + 11;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        _ => return Err("Invalid code length symbol".into()),
                    }
                }
                if all_lens.len() != hlit + hdist {
                    return Err("Dynamic Huffman length mismatch".into());
                }
                dyn_trees = (
                    HuffmanTree::from_lengths(&all_lens[..hlit])?,
                    HuffmanTree::from_lengths(&all_lens[hlit..])?,
                );
                (&dyn_trees.0, &dyn_trees.1)
            };

            loop {
                let sym = lit_tree.decode(&mut br)?;
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let l_idx = (sym - 257) as usize;
                    if l_idx >= LEN_BASE.len() {
                        return Err("Invalid deflate length code".into());
                    }
                    let length =
                        LEN_BASE[l_idx] as usize + br.read_bits(LEN_EXTRA[l_idx])? as usize;
                    let d_sym = dist_tree.decode(&mut br)? as usize;
                    if d_sym >= DIST_BASE.len() {
                        return Err("Invalid deflate distance code".into());
                    }
                    let dist =
                        DIST_BASE[d_sym] as usize + br.read_bits(DIST_EXTRA[d_sym])? as usize;
                    if dist == 0 || dist > out.len() {
                        return Err("Invalid deflate back-reference".into());
                    }
                    for _ in 0..length {
                        let b = out[out.len() - dist];
                        out.push(b);
                    }
                }
            }
        } else {
            return Err("Reserved deflate block type".into());
        }
        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

#[inline]
fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

struct ZipRecord {
    name_bytes: Vec<u8>,
    method: u16,
    crc: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_offset: u32,
}

fn collect_input_entries(paths: &[PathBuf]) -> Result<Vec<(String, PathBuf)>, String> {
    let mut map = BTreeMap::new();
    for input in paths {
        if input.is_file() {
            let name = input
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| format!("Invalid file name: {}", input.display()))?
                .to_string();
            map.insert(name, input.clone());
        } else if input.is_dir() {
            let root_name = input
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("archive")
                .to_string();
            let mut stack = vec![input.clone()];
            while let Some(dir) = stack.pop() {
                let rd = fs::read_dir(&dir)
                    .map_err(|e| format!("read_dir {}: {}", dir.display(), e))?;
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.is_file() {
                        let rel = p
                            .strip_prefix(input)
                            .map_err(|e| format!("strip_prefix: {}", e))?
                            .to_string_lossy()
                            .replace('\\', "/");
                        map.insert(format!("{}/{}", root_name, rel), p);
                    }
                }
            }
        }
    }
    if map.is_empty() {
        return Err("No files found to compress".into());
    }
    Ok(map.into_iter().collect())
}

/// Compresses one or more files/folders into a standard `.zip` archive in 100% pure Rust.
pub fn compress_paths_to_zip(paths: &[PathBuf], dst_zip: &Path) -> Result<usize, String> {
    if let Some(parent) = dst_zip.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {}", e))?;
    }
    let files = collect_input_entries(paths)?;
    let mut out = File::create(dst_zip).map_err(|e| format!("create {:?}: {}", dst_zip, e))?;
    let mut records = Vec::with_capacity(files.len());
    let mut offset = 0u32;

    for (rel_name, path) in &files {
        let raw = fs::read(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
        let crc = crc32(&raw);
        let deflated = deflate_fixed_lz77(&raw);
        let (method, payload): (u16, &[u8]) = if deflated.len() < raw.len() {
            (8, &deflated)
        } else {
            (0, &raw)
        };
        let name_bytes = rel_name.as_bytes().to_vec();
        let comp_size = payload.len() as u32;
        let uncomp_size = raw.len() as u32;

        let mut lh = Vec::with_capacity(30 + name_bytes.len());
        lh.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        lh.extend_from_slice(&20u16.to_le_bytes());
        lh.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        lh.extend_from_slice(&method.to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes());
        lh.extend_from_slice(&0x5421u16.to_le_bytes());
        lh.extend_from_slice(&crc.to_le_bytes());
        lh.extend_from_slice(&comp_size.to_le_bytes());
        lh.extend_from_slice(&uncomp_size.to_le_bytes());
        lh.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes());
        lh.extend_from_slice(&name_bytes);

        out.write_all(&lh).map_err(|e| format!("write lh: {}", e))?;
        out.write_all(payload)
            .map_err(|e| format!("write payload: {}", e))?;

        records.push(ZipRecord {
            name_bytes,
            method,
            crc,
            comp_size,
            uncomp_size,
            local_offset: offset,
        });
        offset = offset
            .checked_add(lh.len() as u32 + comp_size)
            .ok_or("ZIP exceeds 4GB limit")?;
    }

    let cd_start = offset;
    let mut cd_size = 0u32;
    for r in &records {
        let mut cd = Vec::with_capacity(46 + r.name_bytes.len());
        cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0x0800u16.to_le_bytes());
        cd.extend_from_slice(&r.method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0x5421u16.to_le_bytes());
        cd.extend_from_slice(&r.crc.to_le_bytes());
        cd.extend_from_slice(&r.comp_size.to_le_bytes());
        cd.extend_from_slice(&r.uncomp_size.to_le_bytes());
        cd.extend_from_slice(&(r.name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&r.local_offset.to_le_bytes());
        cd.extend_from_slice(&r.name_bytes);
        out.write_all(&cd).map_err(|e| format!("write cd: {}", e))?;
        cd_size += cd.len() as u32;
    }

    let count = records.len() as u16;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&cd_size.to_le_bytes());
    eocd.extend_from_slice(&cd_start.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    out.write_all(&eocd)
        .map_err(|e| format!("write eocd: {}", e))?;

    Ok(records.len())
}

struct ZipEntry {
    name: String,
    method: u16,
    crc32: u32,
    comp_size: usize,
    uncomp_size: usize,
    local_hdr_off: usize,
}

fn parse_zip_entries(zip_bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if zip_bytes.len() < 22 {
        return Err("ZIP too small".into());
    }
    let min_eocd = zip_bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    let mut i = zip_bytes.len() - 22;
    loop {
        if read_u32_le(zip_bytes, i) == 0x0605_4B50 {
            eocd_pos = Some(i);
            break;
        }
        if i <= min_eocd {
            break;
        }
        i -= 1;
    }
    let eocd = eocd_pos.ok_or("Missing ZIP EOCD")?;
    let total_entries = read_u16_le(zip_bytes, eocd + 10) as usize;
    let cd_size = read_u32_le(zip_bytes, eocd + 12) as usize;
    let cd_off = read_u32_le(zip_bytes, eocd + 16) as usize;
    if cd_off + cd_size > zip_bytes.len() {
        return Err("ZIP central directory out of bounds".into());
    }

    let mut entries = Vec::with_capacity(total_entries);
    let mut p = cd_off;
    for _ in 0..total_entries {
        if p + 46 > zip_bytes.len() || read_u32_le(zip_bytes, p) != 0x0201_4B50 {
            return Err("Invalid ZIP central directory entry".into());
        }
        let method = read_u16_le(zip_bytes, p + 10);
        let entry_crc = read_u32_le(zip_bytes, p + 16);
        let comp_size = read_u32_le(zip_bytes, p + 20) as usize;
        let uncomp_size = read_u32_le(zip_bytes, p + 24) as usize;
        let fname_len = read_u16_le(zip_bytes, p + 28) as usize;
        let extra_len = read_u16_le(zip_bytes, p + 30) as usize;
        let comment_len = read_u16_le(zip_bytes, p + 32) as usize;
        let local_hdr_off = read_u32_le(zip_bytes, p + 42) as usize;
        let name_end = p + 46 + fname_len;
        if name_end + extra_len + comment_len > zip_bytes.len() {
            return Err("Truncated ZIP entry metadata".into());
        }
        let name = String::from_utf8_lossy(&zip_bytes[p + 46..name_end]).to_string();
        entries.push(ZipEntry {
            name,
            method,
            crc32: entry_crc,
            comp_size,
            uncomp_size,
            local_hdr_off,
        });
        p = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn extract_zip_entry_bytes(zip_bytes: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    let lh = entry.local_hdr_off;
    if lh + 30 > zip_bytes.len() || read_u32_le(zip_bytes, lh) != 0x0403_4B50 {
        return Err("Invalid ZIP local file header".into());
    }
    let fname_len = read_u16_le(zip_bytes, lh + 26) as usize;
    let extra_len = read_u16_le(zip_bytes, lh + 28) as usize;
    let data_start = lh + 30 + fname_len + extra_len;
    let data_end = data_start + entry.comp_size;
    if data_end > zip_bytes.len() {
        return Err(format!("ZIP entry {} data out of bounds", entry.name));
    }
    let comp_slice = &zip_bytes[data_start..data_end];
    let raw = match entry.method {
        0 => comp_slice.to_vec(),
        8 => inflate_deflate(comp_slice, entry.uncomp_size)?,
        m => return Err(format!("Unsupported ZIP compression method {}", m)),
    };
    if crc32(&raw) != entry.crc32 {
        return Err(format!("CRC32 mismatch extracting {}", entry.name));
    }
    Ok(raw)
}

/// Extracts a `.zip` archive into `dst_dir` in 100% pure Rust, blocking path-traversal attempts.
pub fn extract_zip_bytes_to_dir(zip_bytes: &[u8], dst_dir: &Path) -> Result<usize, String> {
    let entries = parse_zip_entries(zip_bytes)?;
    fs::create_dir_all(dst_dir).map_err(|e| format!("create_dir_all: {}", e))?;

    let mut extracted = 0usize;
    for entry in &entries {
        let rel = entry
            .name
            .replace('/', "\\")
            .trim_start_matches('\\')
            .to_string();
        if rel.is_empty() || rel.contains("..") || rel.contains(':') {
            continue;
        }
        let out_path = dst_dir.join(&rel);
        if entry.name.ends_with('/') || entry.name.ends_with('\\') {
            let _ = fs::create_dir_all(&out_path);
            continue;
        }
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let raw = extract_zip_entry_bytes(zip_bytes, entry)?;
        if out_path.exists() {
            let _ = fs::remove_file(&out_path);
        }
        fs::write(&out_path, &raw)
            .map_err(|e| format!("write {}: {}", out_path.display(), e))?;
        extracted += 1;
    }
    Ok(extracted)
}

/// Reads and extracts `zip_path` into `dst_dir` in 100% pure Rust.
pub fn extract_zip_to_dir(zip_path: &Path, dst_dir: &Path) -> Result<usize, String> {
    let bytes = fs::read(zip_path).map_err(|e| format!("read {}: {}", zip_path.display(), e))?;
    extract_zip_bytes_to_dir(&bytes, dst_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compress_and_extract_roundtrips_files_and_dirs() {
        let base = std::env::temp_dir().join(format!(
            "aura_zip_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_dir = base.join("src");
        let sub_dir = src_dir.join("folder");
        fs::create_dir_all(&sub_dir).unwrap();
        let f1 = src_dir.join("hello.txt");
        let f2 = sub_dir.join("repeat.txt");
        let payload1 = b"AuraOS pure Rust ZIP engine!";
        let payload2 = vec![b'A'; 4096];
        fs::write(&f1, payload1).unwrap();
        fs::write(&f2, &payload2).unwrap();

        let zip_path = base.join("out.zip");
        let count = compress_paths_to_zip(&[f1.clone(), sub_dir.clone()], &zip_path).unwrap();
        assert_eq!(count, 2);

        let dst_dir = base.join("extracted");
        let ext_count = extract_zip_to_dir(&zip_path, &dst_dir).unwrap();
        assert_eq!(ext_count, 2);
        assert_eq!(fs::read(dst_dir.join("hello.txt")).unwrap(), payload1);
        assert_eq!(fs::read(dst_dir.join("folder").join("repeat.txt")).unwrap(), payload2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn blocks_path_traversal_entries() {
        let name = b"../evil.txt";
        let payload = b"bad";
        let crc = crc32(payload);
        let mut zip = Vec::new();
        zip.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(payload);

        let cd_off = zip.len() as u32;
        zip.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_sz = (zip.len() as u32) - cd_off;

        zip.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_sz.to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());

        let base = std::env::temp_dir().join("aura_zip_traversal_test");
        let dst = base.join("out");
        let extracted = extract_zip_bytes_to_dir(&zip, &dst).unwrap();
        assert_eq!(extracted, 0);
        assert!(!base.join("evil.txt").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
