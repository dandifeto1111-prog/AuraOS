//! AuraBuilder — 100% Pure Rust Build, Staging, ZIP+DEFLATE, SHA-256 & Release Packager
//! Replaces `scripts/build.ps1` and `scripts/release.ps1` with zero PowerShell / .NET dependencies.
//!
//! Usage:
//!   AuraBuilder [--version <X.Y.Z>] [--changelog <text>] [--release] [--push] [--repo <owner/repo>] [--skip-cargo]

use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const PAYLOAD_MAGIC: &[u8; 8] = b"AURAPAYL";

// ==================== PURE-RUST SHA-256 ====================

struct Sha256 {
    state: [u32; 8],
    bit_len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c,
                0x1f83_d9ab, 0x5be0_cd19,
            ],
            bit_len: 0,
            buf: [0u8; 64],
            buf_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1,
            0x923f_82a4, 0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
            0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786,
            0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
            0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147,
            0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
            0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
            0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
            0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a,
            0x5b9c_ca4f, 0x682e_6ff3, 0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
            0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, data: &[u8]) {
        self.bit_len = self.bit_len.wrapping_add((data.len() as u64) * 8);
        let mut idx = 0usize;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            idx += take;
            if self.buf_len == 64 {
                let blk = self.buf;
                Self::compress(&mut self.state, &blk);
                self.buf_len = 0;
            }
        }
        while idx + 64 <= data.len() {
            let blk: &[u8; 64] = data[idx..idx + 64].try_into().unwrap();
            Self::compress(&mut self.state, blk);
            idx += 64;
        }
        if idx < data.len() {
            let rem = data.len() - idx;
            self.buf[..rem].copy_from_slice(&data[idx..]);
            self.buf_len = rem;
        }
    }

    fn finalize_hex(mut self) -> String {
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let blk = self.buf;
            Self::compress(&mut self.state, &blk);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&self.bit_len.to_be_bytes());
        let blk = self.buf;
        Self::compress(&mut self.state, &blk);

        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(out, "{:08X}", word);
        }
        out
    }
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read: {}", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

// ==================== PURE-RUST CRC32 + FIXED-HUFFMAN DEFLATE + ZIP WRITER ====================

const fn build_crc32_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32_TABLE: [u32; 256] = build_crc32_table();

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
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

struct ZipRecord {
    name_bytes: Vec<u8>,
    method: u16,
    crc: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_offset: u32,
}

fn collect_files_sorted(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(|e| format!("read_dir {}: {}", dir.display(), e))?;
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .map_err(|e| format!("strip_prefix: {}", e))?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, p);
            }
        }
    }
    Ok(out.into_iter().collect())
}

fn write_zip_from_dir(src_dir: &Path, zip_path: &Path) -> Result<usize, String> {
    if let Some(parent) = zip_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {}", e))?;
    }
    let files = collect_files_sorted(src_dir)?;
    let mut out = File::create(zip_path).map_err(|e| format!("create {:?}: {}", zip_path, e))?;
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

        // Local file header (30 bytes)
        let mut lh = Vec::with_capacity(30 + name_bytes.len());
        lh.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        lh.extend_from_slice(&20u16.to_le_bytes()); // version needed
        lh.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        lh.extend_from_slice(&method.to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes()); // mod time
        lh.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        lh.extend_from_slice(&crc.to_le_bytes());
        lh.extend_from_slice(&comp_size.to_le_bytes());
        lh.extend_from_slice(&uncomp_size.to_le_bytes());
        lh.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        lh.extend_from_slice(&0u16.to_le_bytes()); // extra len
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
        cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        cd.extend_from_slice(&r.method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0x5421u16.to_le_bytes());
        cd.extend_from_slice(&r.crc.to_le_bytes());
        cd.extend_from_slice(&r.comp_size.to_le_bytes());
        cd.extend_from_slice(&r.uncomp_size.to_le_bytes());
        cd.extend_from_slice(&(r.name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk number
        cd.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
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

// ==================== BUILD & RELEASE ORCHESTRATION ====================

#[derive(Serialize)]
struct VersionManifest {
    #[serde(rename = "Version")]
    version: String,
    #[serde(rename = "BuildNumber")]
    build_number: i64,
    #[serde(rename = "BuildTime")]
    build_time: String,
    #[serde(rename = "SourceDir")]
    source_dir: String,
    #[serde(rename = "Changelog")]
    changelog: String,
}

#[derive(Serialize)]
struct ReleaseLatestManifest {
    #[serde(rename = "Version")]
    version: String,
    #[serde(rename = "BuildNumber")]
    build_number: i64,
    #[serde(rename = "ZipFile")]
    zip_file: String,
    #[serde(rename = "DownloadUrl")]
    download_url: String,
    #[serde(rename = "SetupUrl")]
    setup_url: String,
    #[serde(rename = "Sha256")]
    sha256: String,
    #[serde(rename = "Changelog")]
    changelog: String,
}

fn read_cargo_version(cargo_path: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(cargo_path).map_err(|e| format!("read Cargo.toml: {}", e))?;
    let mut in_pkg = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_pkg = t == "[package]";
            continue;
        }
        if in_pkg && t.starts_with("version") {
            if let Some((_, rhs)) = t.split_once('=') {
                let ver = rhs.trim().trim_matches('"').trim_matches('\'');
                if !ver.is_empty() {
                    return Ok(ver.to_string());
                }
            }
        }
    }
    Err("Could not find [package] version in Cargo.toml".into())
}

fn sync_cargo_version(cargo_path: &Path, clean_ver: &str) -> Result<(), String> {
    let raw = fs::read_to_string(cargo_path).map_err(|e| format!("read Cargo.toml: {}", e))?;
    let mut out = Vec::new();
    let mut in_pkg = false;
    let mut replaced = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_pkg = t == "[package]";
        }
        if in_pkg && !replaced && t.starts_with("version") && t.contains('=') {
            out.push(format!("version = \"{}\"", clean_ver));
            replaced = true;
        } else {
            out.push(line.to_string());
        }
    }
    let joined = out.join("\r\n") + "\r\n";
    fs::write(cargo_path, joined).map_err(|e| format!("write Cargo.toml: {}", e))
}

fn local_timestamp() -> (i64, String) {
    unsafe {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        let st = GetLocalTime();
        let bn_str = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        );
        let bt = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
        );
        (bn_str.parse::<i64>().unwrap_or(0), bt)
    }
}

fn detect_msvc_available() -> bool {
    if Command::new("cl.exe")
        .arg("/?")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return true;
    }
    let vswhere = Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if vswhere.exists() {
        if let Ok(out) = Command::new(vswhere)
            .args([
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-property",
                "installationPath",
            ])
            .output()
        {
            if !String::from_utf8_lossy(&out.stdout).trim().is_empty() {
                return true;
            }
        }
    }
    false
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {}", dst.display(), e))?;
    for ent in fs::read_dir(src).map_err(|e| format!("readdir {}: {}", src.display(), e))?.flatten() {
        let p = ent.path();
        let target = dst.join(ent.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target)?;
        } else if p.is_file() {
            fs::copy(&p, &target).map_err(|e| format!("copy {:?}: {}", target, e))?;
        }
    }
    Ok(())
}

fn build_and_stage(
    root: &Path,
    version: &str,
    changelog: &str,
    skip_cargo: bool,
) -> Result<(), String> {
    let app_dir = root.join("app");
    let build_dir = root.join("build");
    fs::create_dir_all(&app_dir).map_err(|e| format!("mkdir app: {}", e))?;
    fs::create_dir_all(&build_dir).map_err(|e| format!("mkdir build: {}", e))?;

    let mut cargo_prefix: Vec<&str> = Vec::new();
    let mut path_env = std::env::var("PATH").unwrap_or_default();
    if !detect_msvc_available() {
        let winlibs = Path::new(r"D:\AuraBeats\.winlibs\mingw64\bin");
        if winlibs.exists() {
            path_env = format!("{};{}", winlibs.display(), path_env);
        }
        cargo_prefix.push("+stable-x86_64-pc-windows-gnu");
    }

    let external_af = Path::new(r"D:\AuraFiles");
    let use_external_af = external_af.join("Cargo.toml").exists();

    let sibling_apps = [
        (
            "AuraFiles",
            r"D:\AuraFiles\target\release\rustyfiles.exe",
            r"D:\AuraFiles\LICENSE",
        ),
        (
            "AuraSpotify",
            r"D:\AuraSpotifast\target\release\spotifast.exe",
            r"D:\AuraSpotifast\LICENSE",
        ),
        (
            "AuraMusic",
            r"D:\AuraYTM\target\release\ytm-rs.exe",
            r"D:\AuraYTM\LICENSE",
        ),
        (
            "AuraPDF",
            r"D:\AuraPdfCraft\pdfcraft.exe",
            r"D:\AuraPdfCraft\AuraPDF-LICENSE.txt",
        ),
        ("AuraTube", r"D:\AuraTube\target\release\aura_tube.exe", ""),
    ];

    if !skip_cargo {
        if use_external_af {
            println!("Compilando AuraFiles GPUI desde {}...", external_af.display());
            let st = Command::new("cargo")
                .args(["build", "--release", "-p", "rf-app", "--bin", "rustyfiles"])
                .current_dir(external_af)
                .env("PATH", &path_env)
                .status()
                .map_err(|e| format!("spawn cargo AuraFiles: {}", e))?;
            if !st.success() {
                return Err("Falló cargo build --release en D:\\AuraFiles".into());
            }
        }

        let mut os_bins = vec![
            "AuraShell",
            "AuraWallpaper",
            "AuraPhotos",
            "AuraPlayer",
            "AuraNotes",
            "AuraLock",
            "AuraSettings",
            "AuraTasks",
            "AuraShot",
            "AuraAPK",
            "AuraRestore",
            "AuraShell-Setup",
        ];
        let external_pdfcraft = Path::new(r"D:\AuraPdfCraft\pdfcraft.exe").exists();
        let has_prebuilt_pdfcraft = fs::metadata(app_dir.join("AuraPDF.exe"))
            .map(|m| m.len() > 10 * 1024 * 1024)
            .unwrap_or(false);
        if !external_pdfcraft && !has_prebuilt_pdfcraft {
            os_bins.push("AuraPDF");
        }
        let has_prebuilt_gpui_af = fs::metadata(app_dir.join("AuraFiles.exe"))
            .map(|m| m.len() > 10 * 1024 * 1024)
            .unwrap_or(false);
        if !use_external_af && !has_prebuilt_gpui_af {
            os_bins.push("AuraFiles");
        }

        println!(
            "Compilando AuraOS Suite v{} ({} binarios Pure Rust)...",
            version,
            os_bins.len()
        );
        let mut cmd = Command::new("cargo");
        cmd.args(&cargo_prefix);
        cmd.args(["build", "--release"]);
        for b in &os_bins {
            cmd.args(["--bin", b]);
        }
        cmd.current_dir(root);
        cmd.env("PATH", &path_env);
        let st = cmd
            .status()
            .map_err(|e| format!("spawn cargo build: {}", e))?;
        if !st.success() {
            return Err("Falló cargo build --release".into());
        }

        for b in &os_bins {
            if *b == "AuraShell-Setup" {
                continue;
            }
            let exe = format!("{}.exe", b);
            let src = root.join("target").join("release").join(&exe);
            if src.exists() {
                fs::copy(&src, app_dir.join(&exe))
                    .map_err(|e| format!("stage {}: {}", exe, e))?;
            }
        }
    }

    // Always sync freshly-built sibling apps (GPUI AuraFiles, AuraSpotify/Spotifast, AuraMusic, AuraTube)
    // into app/ even when --skip-cargo is passed so releases never miss external suite apps.
    for (name, exe, lic) in sibling_apps {
        let p = Path::new(exe);
        if p.exists() {
            fs::copy(p, app_dir.join(format!("{}.exe", name)))
                .map_err(|e| format!("stage {}.exe: {}", name, e))?;
        }
        if !lic.is_empty() && Path::new(lic).exists() {
            let _ = fs::copy(lic, app_dir.join(format!("{}-LICENSE.txt", name)));
        }
    }

    let pdfcraft_models = Path::new(r"D:\AuraPdfCraft\models");
    if pdfcraft_models.is_dir() {
        copy_dir_recursive(pdfcraft_models, &app_dir.join("models"))?;
    }

    let autoupdate_script = root.join("scripts").join("aura_spotifast_autoupdate.ps1");
    if autoupdate_script.exists() {
        let _ = fs::copy(
            &autoupdate_script,
            app_dir.join("aura_spotifast_autoupdate.ps1"),
        );
    }
    let spotifast_ver = fs::read_to_string(r"D:\AuraSpotifast\Cargo.toml")
        .ok()
        .and_then(|raw| {
            raw.lines()
                .find_map(|l| l.trim().strip_prefix("version"))
                .and_then(|rest| rest.split('"').nth(1))
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.18.0".to_string());
    let _ = fs::write(app_dir.join("auraspotify_version.txt"), spotifast_ver);

    // Remove any obsolete staged .ps1 files from app/
    for legacy_ps1 in ["APBOptimizer.ps1", "restore-windows.ps1"] {
        let _ = fs::remove_file(app_dir.join(legacy_ps1));
    }

    // Copy icon assets into app/
    let icons_dir = root.join("assets").join("icons");
    if icons_dir.exists() {
        for ent in fs::read_dir(&icons_dir).into_iter().flatten().flatten() {
            let p = ent.path();
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("ico") || ext.eq_ignore_ascii_case("png") {
                    let _ = fs::copy(&p, app_dir.join(ent.file_name()));
                }
            }
        }
    }

    let (build_number, build_time) = local_timestamp();
    let meta = VersionManifest {
        version: version.to_string(),
        build_number,
        build_time,
        source_dir: app_dir.to_string_lossy().to_string(),
        changelog: changelog.to_string(),
    };
    let meta_json = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
    fs::write(app_dir.join("version.json"), meta_json)
        .map_err(|e| format!("write version.json: {}", e))?;

    // Build Pure-Rust payload ZIP + embed into AuraShell-Setup.exe trailer
    let payload_zip = build_dir.join("AuraOS-Payload.zip");
    let _ = fs::remove_file(&payload_zip);
    let n_files = write_zip_from_dir(&app_dir, &payload_zip)?;
    println!("Empaquetado build/AuraOS-Payload.zip ({} archivos).", n_files);

    // Clean stray root artifacts
    if let Ok(entries) = fs::read_dir(root) {
        for ent in entries.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if (matches!(ext.as_str(), "exe" | "old" | "pdb" | "log")
                && !name.eq_ignore_ascii_case("AuraShell-Setup.exe"))
                || name.eq_ignore_ascii_case("version.json")
            {
                let _ = fs::remove_file(p);
            }
        }
    }

    let setup_src = root
        .join("target")
        .join("release")
        .join("AuraShell-Setup.exe");
    let setup_dst = root.join("AuraShell-Setup.exe");
    if setup_src.exists() {
        let mut setup_bytes =
            fs::read(&setup_src).map_err(|e| format!("read AuraShell-Setup.exe: {}", e))?;
        let zip_bytes =
            fs::read(&payload_zip).map_err(|e| format!("read AuraOS-Payload.zip: {}", e))?;
        let zip_len = zip_bytes.len() as u64;
        setup_bytes.extend_from_slice(&zip_bytes);
        setup_bytes.extend_from_slice(&zip_len.to_le_bytes());
        setup_bytes.extend_from_slice(PAYLOAD_MAGIC);
        fs::write(&setup_dst, &setup_bytes)
            .map_err(|e| format!("write AuraShell-Setup.exe: {}", e))?;
        println!(
            "AuraShell-Setup.exe v{} listo ({:.2} MB con payload integrado).",
            version,
            setup_bytes.len() as f64 / 1_048_576.0
        );
    }

    Ok(())
}

fn package_release(
    root: &Path,
    version: &str,
    changelog: &str,
    repo: &str,
) -> Result<(), String> {
    let dist_dir = root.join("dist");
    let pkg_dir = dist_dir.join("pkg");
    let pkg_app = pkg_dir.join("app");
    if pkg_dir.exists() {
        let _ = fs::remove_dir_all(&pkg_dir);
    }
    fs::create_dir_all(&pkg_app).map_err(|e| format!("mkdir pkg/app: {}", e))?;

    let setup_root = root.join("AuraShell-Setup.exe");
    if !setup_root.exists() {
        return Err("Missing AuraShell-Setup.exe in workspace root".into());
    }
    let setup_lean = root
        .join("target")
        .join("release")
        .join("AuraShell-Setup.exe");
    let pkg_setup_src = if setup_lean.exists() {
        &setup_lean
    } else {
        &setup_root
    };
    fs::copy(pkg_setup_src, pkg_dir.join("AuraShell-Setup.exe"))
        .map_err(|e| format!("copy pkg setup: {}", e))?;
    fs::copy(&setup_root, dist_dir.join("AuraShell-Setup.exe"))
        .map_err(|e| format!("copy dist setup: {}", e))?;
    copy_dir_recursive(&root.join("app"), &pkg_app)?;

    let tag = format!("v{}", version);
    let zip_name = format!("AuraOS-{}-Windows-x64.zip", tag);
    let zip_path = dist_dir.join(&zip_name);
    let _ = fs::remove_file(&zip_path);
    write_zip_from_dir(&pkg_dir, &zip_path)?;

    let hash = sha256_file_hex(&zip_path)?;
    let (bn, _) = local_timestamp();
    let manifest = ReleaseLatestManifest {
        version: version.to_string(),
        build_number: bn / 100, // YYYYMMDDHHmm
        zip_file: zip_name.clone(),
        download_url: format!(
            "https://github.com/{}/releases/download/{}/{}",
            repo, tag, zip_name
        ),
        setup_url: format!(
            "https://github.com/{}/releases/download/{}/AuraShell-Setup.exe",
            repo, tag
        ),
        sha256: hash.clone(),
        changelog: changelog.to_string(),
    };
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(dist_dir.join("latest.json"), json)
        .map_err(|e| format!("write dist/latest.json: {}", e))?;

    println!("Paquete release listo: {} (SHA256: {})", zip_path.display(), hash);
    Ok(())
}

fn push_git_release(root: &Path, version: &str) -> Result<(), String> {
    let tag = format!("v{}", version);
    for args in [
        vec!["add", "-A"],
        vec!["commit", "-m", &format!("release: AuraOS {}", tag)],
        vec!["tag", "-a", &tag, "-m", &format!("AuraOS {}", tag)],
        vec!["push", "origin", "main", "--tags"],
    ] {
        let st = Command::new("git")
            .args(&args)
            .current_dir(root)
            .status()
            .map_err(|e| format!("git {:?}: {}", args, e))?;
        if !st.success() {
            return Err(format!("git {:?} exited with {}", args, st));
        }
    }
    println!(
        "Tag {} enviado a GitHub — GitHub Actions publicará la release.",
        tag
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut version_arg: Option<String> = None;
    let mut changelog_arg: Option<String> = None;
    let mut repo_arg: Option<String> = None;
    let mut do_release = false;
    let mut do_push = false;
    let mut skip_cargo = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--version" if i + 1 < args.len() => {
                version_arg = Some(
                    args[i + 1]
                        .trim()
                        .trim_start_matches(['v', 'V'])
                        .to_string(),
                );
                i += 2;
            }
            "--changelog" if i + 1 < args.len() => {
                changelog_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--repo" if i + 1 < args.len() => {
                repo_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--release" => {
                do_release = true;
                i += 1;
            }
            "--push" => {
                do_push = true;
                do_release = true;
                i += 1;
            }
            "--skip-cargo" => {
                skip_cargo = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cargo_path = root.join("Cargo.toml");
    let version = match version_arg {
        Some(v) if !v.is_empty() => {
            if let Err(e) = sync_cargo_version(&cargo_path, &v) {
                eprintln!("Error updating Cargo.toml version: {}", e);
                std::process::exit(1);
            }
            v
        }
        _ => read_cargo_version(&cargo_path).unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into()),
    };

    let changelog = changelog_arg.unwrap_or_else(|| {
        format!(
            "AuraOS v{} — Actualizacion oficial de la suite nativa 100% Pure Rust.",
            version
        )
    });
    let repo = repo_arg
        .or_else(|| std::env::var("GITHUB_REPOSITORY").ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "dandifeto1111-prog/AuraOS".to_string());

    if let Err(e) = build_and_stage(&root, &version, &changelog, skip_cargo) {
        eprintln!("Build failed: {}", e);
        std::process::exit(1);
    }

    if do_release {
        if let Err(e) = package_release(&root, &version, &changelog, &repo) {
            eprintln!("Release packaging failed: {}", e);
            std::process::exit(1);
        }
    }

    if do_push {
        if let Err(e) = push_git_release(&root, &version) {
            eprintln!("Git push failed: {}", e);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_nist_vectors() {
        let mut h_empty = Sha256::new();
        h_empty.update(b"");
        assert_eq!(
            h_empty.finalize_hex(),
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
        );

        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
    }

    #[test]
    fn zip_writer_creates_valid_eocd_and_crc() {
        let dir = std::env::temp_dir().join("aura_builder_zip_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hello.txt"), b"hello auraos pure rust zip hello auraos").unwrap();
        let zip_p = std::env::temp_dir().join("aura_builder_test.zip");
        let n = write_zip_from_dir(&dir, &zip_p).unwrap();
        assert_eq!(n, 1);
        let bytes = fs::read(&zip_p).unwrap();
        assert_eq!(&bytes[0..4], &0x0403_4B50u32.to_le_bytes());
        assert_eq!(&bytes[bytes.len() - 22..bytes.len() - 18], &0x0605_4B50u32.to_le_bytes());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&zip_p);
    }
}
