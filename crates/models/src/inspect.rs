//! Looks inside a model file before anything loads it.
//!
//! A matching hash proves that a file is the one the registry names, not that
//! it is harmless. ONNX and GGUF hold data rather than programs, and these
//! checks confirm that a file really is only that:
//!
//! * ONNX: standard operators only, no reference to another file, no custom
//!   code hook, and nothing in the file outside the model message.
//! * GGUF: the header is consistent and the tensors account for every byte.
//! * Both: no Windows, Linux or macOS program embedded.

use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{bail, ensure, Context, Result};

const MAX_ONNX: u64 = 4 << 30;

pub fn inspect(path: &Path) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "onnx" => {
            let len = path.metadata()?.len();
            ensure!(len < MAX_ONNX, "ONNX file is unexpectedly large");
            let data = std::fs::read(path)?;
            onnx(&data)?;
            ensure!(!has_program(&data), "the file contains an embedded program");
            Ok(())
        }
        "gguf" => {
            gguf(path)?;
            let mut f = File::open(path)?;
            let mut buf = vec![0u8; 32 << 20];
            let mut kept = 0;
            loop {
                let n = f.read(&mut buf[kept..])?;
                if n == 0 {
                    return Ok(());
                }
                let end = kept + n;
                ensure!(!has_program(&buf[..end]), "the file contains an embedded program");
                // Overlap, so a header across two reads is still seen.
                kept = end.min(4096);
                buf.copy_within(end - kept..end, 0);
            }
        }
        // Pickle-based formats can run code when opened.
        "pt" | "pth" | "bin" | "ckpt" | "pkl" => bail!("{ext} files can run code when opened and are never loaded"),
        _ => Ok(()),
    }
}

/// True for a valid PE header, or an ELF or 64-bit Mach-O header with sane fields.
/// Random weights contain the bare magic numbers, so the fields matter.
fn has_program(d: &[u8]) -> bool {
    let u32_at = |i: usize| d.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let u16_at = |i: usize| d.get(i..i + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()));
    for (i, w) in d.windows(4).enumerate() {
        match w {
            [b'M', b'Z', ..] => {
                let Some(off) = u32_at(i + 60) else { continue };
                if (64..4096).contains(&off) && d.get(i + off as usize..i + off as usize + 4) == Some(b"PE\0\0") {
                    return true;
                }
            }
            [0x7f, b'E', b'L', b'F'] => {
                let ident = d.get(i + 4..i + 7);
                let kind = u16_at(i + 16).unwrap_or(0);
                let version = u32_at(i + 20).unwrap_or(0);
                if matches!(ident, Some([1 | 2, 1, 1])) && (1..=4).contains(&kind) && version == 1 {
                    return true;
                }
            }
            [0xcf, 0xfa, 0xed, 0xfe] => {
                let cpu = u32_at(i + 4).unwrap_or(0);
                let kind = u32_at(i + 12).unwrap_or(0);
                if matches!(cpu, 0x0100_0007 | 0x0100_000c) && (1..=12).contains(&kind) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

// ---------------------------------------------------------------- ONNX

enum Field<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Fixed,
}

/// Minimal protobuf reader: yields `(field number, value)`.
fn fields(mut d: &[u8]) -> Result<Vec<(u64, Field<'_>)>> {
    fn varint(d: &mut &[u8]) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let (b, rest) = d.split_first().context("truncated model file")?;
            *d = rest;
            v |= ((b & 0x7f) as u64).checked_shl(shift).unwrap_or(0);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        bail!("malformed model file")
    }
    let mut out = Vec::new();
    while !d.is_empty() {
        let tag = varint(&mut d)?;
        let mut take = |n: usize| -> Result<&[u8]> {
            ensure!(n <= d.len(), "truncated model file");
            let (a, b) = d.split_at(n);
            d = b;
            Ok(a)
        };
        let f = match tag & 7 {
            0 => Field::Int(varint(&mut d)?),
            1 => take(8).map(|_| Field::Fixed)?,
            5 => take(4).map(|_| Field::Fixed)?,
            2 => {
                let n = varint(&mut d)? as usize;
                ensure!(n <= d.len(), "truncated model file");
                let (a, b) = d.split_at(n);
                d = b;
                Field::Bytes(a)
            }
            _ => bail!("the file has data that is not part of an ONNX model"),
        };
        out.push((tag >> 3, f));
    }
    Ok(out)
}

fn onnx(d: &[u8]) -> Result<()> {
    let mut graph = None;
    let mut domains = BTreeSet::new();
    for (n, f) in fields(d)? {
        match (n, f) {
            (7, Field::Bytes(g)) => graph = Some(g),
            (8, Field::Bytes(op)) => {
                for (n, f) in fields(op)? {
                    if let (1, Field::Bytes(dom)) = (n, f) {
                        domains.insert(String::from_utf8_lossy(dom).into_owned());
                    }
                }
            }
            (1..=8 | 14 | 20 | 25 | 26, _) => {}
            (n, _) => bail!("unknown field {n} in the ONNX file"),
        }
    }
    walk_graph(graph.context("not an ONNX model")?, &mut domains, 0)?;
    // com.microsoft holds ONNX Runtime's own built-in operators.
    let odd: Vec<_> =
        domains.iter().filter(|d| !matches!(d.as_str(), "" | "ai.onnx" | "ai.onnx.ml" | "com.microsoft")).collect();
    ensure!(odd.is_empty(), "the model needs custom operators: {odd:?}");
    Ok(())
}

fn walk_graph(g: &[u8], domains: &mut BTreeSet<String>, depth: u32) -> Result<()> {
    ensure!(depth < 16, "ONNX graphs are nested too deeply");
    for (n, f) in fields(g)? {
        match (n, f) {
            (1, Field::Bytes(node)) => {
                for (n, f) in fields(node)? {
                    match (n, f) {
                        (4, Field::Bytes(b"PythonOp" | b"PyOp" | b"EPContext")) => {
                            bail!("the model contains an operator that runs outside code")
                        }
                        (7, Field::Bytes(dom)) => {
                            domains.insert(String::from_utf8_lossy(dom).into_owned());
                        }
                        (5, Field::Bytes(attr)) => {
                            for (n, f) in fields(attr)? {
                                match (n, f) {
                                    (5, Field::Bytes(t)) => tensor(t)?,
                                    (6 | 11, Field::Bytes(g)) => walk_graph(g, domains, depth + 1)?,
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            (5, Field::Bytes(t)) => tensor(t)?,
            _ => {}
        }
    }
    Ok(())
}

fn tensor(t: &[u8]) -> Result<()> {
    for (n, f) in fields(t)? {
        if matches!((n, &f), (13, Field::Bytes(_)) | (14, Field::Int(1))) {
            bail!("the model reads weights from another file");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- GGUF

struct Reader<R> {
    r: R,
    len: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn u32(&mut self) -> Result<u32> {
        let mut b = [0; 4];
        self.r.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> Result<u64> {
        let mut b = [0; 8];
        self.r.read_exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn skip(&mut self, n: u64) -> Result<()> {
        ensure!(n <= self.len, "malformed GGUF header");
        self.r.seek_relative_checked(n)
    }
    fn string(&mut self) -> Result<Vec<u8>> {
        let n = self.u64()?;
        ensure!(n < 64 << 20, "malformed GGUF header");
        let mut v = vec![0; n as usize];
        self.r.read_exact(&mut v)?;
        Ok(v)
    }
    fn skip_value(&mut self, t: u32, depth: u32) -> Result<()> {
        match t {
            0 | 1 | 7 => self.skip(1),
            2 | 3 => self.skip(2),
            4..=6 => self.skip(4),
            10..=12 => self.skip(8),
            8 => {
                let n = self.u64()?;
                self.skip(n)
            }
            9 if depth < 4 => {
                let et = self.u32()?;
                let n = self.u64()?;
                ensure!(n < 1 << 28, "malformed GGUF header");
                (0..n).try_for_each(|_| self.skip_value(et, depth + 1))
            }
            _ => bail!("malformed GGUF header"),
        }
    }
}

trait SeekChecked {
    fn seek_relative_checked(&mut self, n: u64) -> Result<()>;
}

impl<R: Seek> SeekChecked for R {
    fn seek_relative_checked(&mut self, n: u64) -> Result<()> {
        self.seek(SeekFrom::Current(i64::try_from(n)?))?;
        Ok(())
    }
}

/// Elements per block and bytes per block of a ggml tensor type.
fn block(t: u32) -> Option<(u64, u64)> {
    Some(match t {
        0 | 26 => (1, 4),
        1 | 25 | 30 => (1, 2),
        24 => (1, 1),
        27 | 28 => (1, 8),
        2 => (32, 18),
        3 => (32, 20),
        6 => (32, 22),
        7 => (32, 24),
        8 => (32, 34),
        10 | 29 => (256, if t == 10 { 84 } else { 56 }),
        11 => (256, 110),
        12 => (256, 144),
        13 => (256, 176),
        14 => (256, 210),
        16 => (256, 66),
        17 => (256, 74),
        18 => (256, 98),
        19 => (256, 50),
        20 => (32, 18),
        21 => (256, 110),
        22 => (256, 82),
        23 => (256, 136),
        34 => (256, 54),
        35 => (256, 66),
        _ => return None,
    })
}

fn gguf(path: &Path) -> Result<()> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    // BufReader::seek drops its buffer, so metadata arrays use seek_relative.
    let mut r = Reader { r: Relative(BufReader::with_capacity(1 << 16, f)), len };
    ensure!(r.u32()? == u32::from_le_bytes(*b"GGUF"), "not a GGUF model");
    let version = r.u32()?;
    ensure!((2..=3).contains(&version), "unsupported GGUF version {version}");
    let (tensors, pairs) = (r.u64()?, r.u64()?);
    ensure!(tensors < 1 << 20 && pairs < 1 << 16, "malformed GGUF header");
    let mut align = 32u64;
    for _ in 0..pairs {
        let key = r.string()?;
        let t = r.u32()?;
        if key == b"general.alignment" && t == 4 {
            align = r.u32()? as u64;
            ensure!(align.is_power_of_two(), "malformed GGUF header");
        } else {
            r.skip_value(t, 0)?;
        }
    }
    let mut extents = Vec::with_capacity(tensors as usize);
    for _ in 0..tensors {
        r.string()?;
        let dims = r.u32()?;
        ensure!(dims <= 8, "malformed GGUF header");
        let mut n = 1u64;
        for _ in 0..dims {
            n = n.checked_mul(r.u64()?).context("malformed GGUF header")?;
        }
        let t = r.u32()?;
        let off = r.u64()?;
        // Unknown future type: the size cannot be checked, but nothing else is affected.
        let Some((per, bytes)) = block(t) else {
            tracing::warn!("{}: tensor type {t} is not known to this check", path.display());
            return Ok(());
        };
        extents.push((off, n / per * bytes));
    }
    let base = r.r.0.stream_position()?.next_multiple_of(align);
    extents.sort_unstable();
    let mut end = 0u64;
    for (off, size) in extents {
        ensure!(off >= end && off - end < align, "the file has bytes that belong to no tensor");
        end = off + size;
    }
    let used = base + end;
    ensure!(used <= len, "the file is shorter than its header says");
    ensure!(len - used < align, "the file has {} extra bytes after the model", len - used);
    Ok(())
}

/// Keeps the buffer when skipping short distances.
struct Relative(BufReader<File>);

impl Read for Relative {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}

impl Seek for Relative {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        match p {
            SeekFrom::Current(n) => self.0.seek_relative(n).map(|_| 0),
            p => self.0.seek(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(n: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![n << 3 | 2, body.len() as u8];
        v.extend(body);
        v
    }

    #[test]
    fn standard_onnx_passes_and_custom_code_does_not() {
        let model = |domain: &[u8], op: &[u8]| msg(7, &msg(1, &[msg(4, op), msg(7, domain)].concat()));
        assert!(onnx(&model(b"", b"Conv")).is_ok());
        assert!(onnx(&model(b"evil.ops", b"Conv")).is_err());
        assert!(onnx(&model(b"com.microsoft", b"PythonOp")).is_err());
        // Initializer with data_location = EXTERNAL.
        assert!(onnx(&msg(7, &msg(5, &[14 << 3, 1]))).is_err());
        let mut trailing = model(b"", b"Conv");
        trailing.extend(b"MZ\x90\x00 payload");
        assert!(onnx(&trailing).is_err());
    }

    #[test]
    fn programs_are_found_but_bare_magic_is_not() {
        let mut exe = vec![0u8; 400];
        exe[100..102].copy_from_slice(b"MZ");
        exe[160..164].copy_from_slice(&128u32.to_le_bytes());
        assert!(!has_program(&exe));
        exe[228..232].copy_from_slice(b"PE\0\0");
        assert!(has_program(&exe));
    }

    #[test]
    fn gguf_must_account_for_every_byte() {
        let mut g = b"GGUF".to_vec();
        g.extend(3u32.to_le_bytes());
        g.extend(1u64.to_le_bytes());
        g.extend(0u64.to_le_bytes());
        g.extend(1u64.to_le_bytes());
        g.push(b't');
        g.extend(1u32.to_le_bytes());
        g.extend(16u64.to_le_bytes());
        g.extend(0u32.to_le_bytes());
        g.extend(0u64.to_le_bytes());
        g.resize(g.len().next_multiple_of(32) + 64, 0);
        let dir = std::env::temp_dir().join(format!("mt-gguf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.gguf");
        std::fs::write(&p, &g).unwrap();
        assert!(inspect(&p).is_ok());
        g.extend([1; 500]);
        std::fs::write(&p, &g).unwrap();
        assert!(inspect(&p).unwrap_err().to_string().contains("extra bytes"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pickle_formats_are_refused() {
        assert!(inspect(Path::new("model.pt")).is_err());
    }
}
