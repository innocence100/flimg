use sha2::{Digest, Sha256};
use std::io::{self, Write};

pub const MAGIC: &[u8; 8] = b"FLIMG\r\n\x1a";
pub const VERSION: u8 = 1;
pub const JPEG: u8 = 1;
pub const PNG: u8 = 2;

// magic + version + kind + original length + payload length + original SHA-256
const HEADER_LEN: usize = 8 + 1 + 1 + 8 + 8 + 32;

pub struct Container<'a> {
    pub kind: u8,
    pub original_len: u64,
    pub original_hash: Option<&'a [u8]>,
    pub payload: &'a [u8],
    pub legacy: bool,
}

pub fn encode(
    kind: u8,
    original: &[u8],
    payload: &[u8],
    output: &mut impl Write,
) -> Result<(), String> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.push(VERSION);
    header.push(kind);
    header.extend_from_slice(&(original.len() as u64).to_le_bytes());
    header.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    header.extend_from_slice(&Sha256::digest(original));

    output.write_all(&header).map_err(|e| e.to_string())?;
    output.write_all(payload).map_err(|e| e.to_string())
}

pub fn parse(data: &[u8]) -> Result<Container<'_>, String> {
    let mut reader = Reader::new(data);
    if matches!(data.first(), Some(&JPEG) | Some(&PNG)) {
        let kind = reader.byte()?;
        let original_len = u64::from(reader.u32()?);
        return Ok(Container {
            kind,
            original_len,
            original_hash: None,
            payload: reader.remaining,
            legacy: true,
        });
    }

    if reader.take(MAGIC.len())? != MAGIC {
        return Err("无效 flimg 文件标记".into());
    }
    let version = reader.byte()?;
    if version != VERSION {
        return Err(format!("不支持 flimg 格式版本: {version}"));
    }
    let kind = reader.byte()?;
    if kind != JPEG && kind != PNG {
        return Err(format!("未知类型: 0x{kind:02x}"));
    }
    let original_len = reader.u64()?;
    let payload_len = usize::try_from(reader.u64()?).map_err(|_| "payload 长度过大")?;
    let original_hash = reader.take(32)?;
    let payload = reader.take(payload_len)?;
    reader.finish()?;

    Ok(Container {
        kind,
        original_len,
        original_hash: Some(original_hash),
        payload,
        legacy: false,
    })
}

pub struct Reader<'a> {
    remaining: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { remaining: data }
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if len > self.remaining.len() {
            return Err("flimg 数据不完整或长度字段无效".into());
        }
        let (value, remaining) = self.remaining.split_at(len);
        self.remaining = remaining;
        Ok(value)
    }

    pub fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn blob(&mut self) -> Result<&'a [u8], String> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    pub fn finish(self) -> Result<(), String> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err("flimg 存在多余的未消费数据".into())
        }
    }
}

// Hash decoded bytes as they are written to the CLI's temporary output. The
// caller must only publish that output after finish() has succeeded.
pub struct CheckedWriter<'a, W> {
    output: &'a mut W,
    expected_len: u64,
    written: u64,
    hash: Sha256,
}

impl<'a, W: Write> CheckedWriter<'a, W> {
    pub fn new(output: &'a mut W, expected_len: u64) -> Self {
        Self {
            output,
            expected_len,
            written: 0,
            hash: Sha256::new(),
        }
    }

    pub fn finish(self, expected_hash: Option<&[u8]>) -> Result<(), String> {
        if self.written != self.expected_len {
            return Err(format!(
                "还原长度不符: expected {}, got {}",
                self.expected_len, self.written
            ));
        }
        if let Some(expected) = expected_hash
            && self.hash.finalize()[..] != *expected
        {
            return Err("原文件 SHA-256 校验失败".into());
        }
        Ok(())
    }
}

impl<W: Write> Write for CheckedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.expected_len - self.written {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "还原数据超过原文件长度",
            ));
        }
        let written = self.output.write(buf)?;
        self.hash.update(&buf[..written]);
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
