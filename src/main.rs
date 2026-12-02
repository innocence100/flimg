use clap::Parser;
use crc32fast::Hasher as Crc32Hasher;
use lepton_jpeg::{DEFAULT_THREAD_POOL, EnabledFeatures};
use preflate_rs::{PreflateConfig, PreflateStreamProcessor, recreate_whole_deflate_stream};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod container;
use container::{CheckedWriter, Reader};

#[cfg(test)]
mod tests;

#[derive(Parser)]
#[command(
    name = "flimg",
    about = "Lossless JPEG/PNG preprocessor for zpaq archiving"
)]
struct Cli {
    #[arg(short, long)]
    mode: String,

    #[arg(short, long)]
    input: PathBuf,

    #[arg(short, long)]
    output: PathBuf,
}

// ── JPEG ──

fn encode_jpeg(data: &[u8], output: &mut impl Write) -> Result<(), String> {
    let (encoded, _) = lepton_jpeg::encode_lepton_verify(
        data,
        &EnabledFeatures::compat_lepton_vector_write(),
        &DEFAULT_THREAD_POOL,
    )
    .map_err(|e| format!("Lepton encode: {}", e))?;
    output.write_all(&encoded).map_err(|e| e.to_string())
}

fn decode_jpeg(data: &[u8], output: &mut impl Write) -> Result<(), String> {
    lepton_jpeg::decode_lepton(
        &mut Cursor::new(data),
        output,
        &EnabledFeatures::compat_lepton_vector_read(),
        &DEFAULT_THREAD_POOL,
    )
    .map_err(|e| format!("Lepton decode: {}", e))?;
    Ok(())
}

// ── PNG ──

const PNG_SIG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
const PNG_IEND: &[u8; 12] = b"\0\0\0\0IEND\xae\x42\x60\x82";

struct PngInfo<'a> {
    pre_idat: &'a [u8],
    post_idat: &'a [u8], // Includes the original IEND and any trailing bytes.
    zlib_data: Vec<u8>,
    idat_sizes: Vec<u32>,
}

fn parse_png(data: &[u8]) -> Result<PngInfo<'_>, String> {
    if data.len() < 33 || data[..8] != PNG_SIG {
        return Err("无效 PNG 签名".into());
    }
    let mut pos = 8;
    let mut idat_start = None;
    let mut idat_end = 0;
    let mut all_idat_data = Vec::new();
    let mut idat_sizes = Vec::new();
    let mut idat_closed = false;

    while pos < data.len() {
        if data.len() - pos < 12 {
            return Err("PNG chunk 数据不完整".into());
        }
        let chunk_len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let chunk_type = &data[pos + 4..pos + 8];
        let end = pos
            .checked_add(12)
            .and_then(|n| n.checked_add(chunk_len))
            .filter(|&end| end <= data.len())
            .ok_or("PNG chunk 数据不完整")?;
        let crc = u32::from_be_bytes(data[end - 4..end].try_into().unwrap());
        if crc32fast::hash(&data[pos + 4..end - 4]) != crc {
            return Err(format!(
                "PNG {} CRC 校验失败",
                String::from_utf8_lossy(chunk_type)
            ));
        }
        if pos == 8 && (chunk_type != b"IHDR" || chunk_len != 13) {
            return Err("PNG 首块必须是 13 字节 IHDR".into());
        }
        if pos != 8 && chunk_type == b"IHDR" {
            return Err("PNG 存在重复 IHDR".into());
        }

        if chunk_type == b"IDAT" {
            if idat_closed {
                return Err("PNG IDAT 块必须连续".into());
            }
            idat_start.get_or_insert(pos);
            idat_end = end;
            idat_sizes.push(chunk_len as u32);
            all_idat_data.extend_from_slice(&data[pos + 8..end - 4]);
        } else if chunk_type == b"IEND" {
            let start = idat_start.ok_or("未找到 IDAT 块")?;
            if chunk_len != 0 {
                return Err("PNG IEND 长度必须为零".into());
            }
            if all_idat_data.len() < 6 {
                return Err("IDAT 数据过短".into());
            }
            return Ok(PngInfo {
                pre_idat: &data[8..start],
                post_idat: &data[idat_end..],
                zlib_data: all_idat_data,
                idat_sizes,
            });
        } else {
            if idat_start.is_some() {
                idat_closed = true;
            }
        }
        pos = end;
    }
    Err("PNG 缺少 IEND".into())
}

fn encode_png(data: &[u8], output: &mut impl Write) -> Result<(), String> {
    let info = parse_png(data)?;
    let zlib_header = &info.zlib_data[..2];
    validate_zlib_header(zlib_header)?;
    let deflate_end = info.zlib_data.len() - 4;
    let deflate_data = &info.zlib_data[2..deflate_end];
    let config = PreflateConfig::default();
    let mut processor = PreflateStreamProcessor::new(&config);
    let result = processor
        .decompress(deflate_data)
        .map_err(|e| format!("preflate: {}", e))?;
    if !processor.is_done() || result.compressed_size != deflate_data.len() {
        return Err("DEFLATE 未完整处理或存在多余数据（可能超过解压内存限制）".into());
    }
    let plain_bytes = processor.plain_text().text();
    let corrections = &result.corrections;

    // Verify adler32
    let computed = adler32(plain_bytes);
    let stored = u32::from_be_bytes(info.zlib_data[deflate_end..].try_into().unwrap());
    if computed != stored {
        return Err(format!(
            "adler32 mismatch: computed 0x{:08x}, stored 0x{:08x}",
            computed, stored
        ));
    }

    write_blob(output, info.pre_idat)?;
    output.write_all(zlib_header).map_err(|e| e.to_string())?;
    write_len(output, info.idat_sizes.len())?;
    for &s in &info.idat_sizes {
        output
            .write_all(&s.to_le_bytes())
            .map_err(|e| e.to_string())?;
    }
    write_blob(output, corrections)?;
    write_blob(output, plain_bytes)?;
    write_blob(output, info.post_idat)?;
    Ok(())
}

fn decode_png(data: &[u8], legacy: bool, output: &mut impl Write) -> Result<(), String> {
    let mut reader = Reader::new(data);
    let pre_idat = reader.blob()?;
    let zlib_header = reader.take(2)?;
    validate_zlib_header(zlib_header)?;
    let idat_count = reader.u32()? as usize;
    if idat_count == 0 {
        return Err("未找到 IDAT 块".into());
    }
    let table_len = idat_count.checked_mul(4).ok_or("IDAT 数量过大")?;
    let idat_sizes = reader.take(table_len)?.as_chunks::<4>().0;
    let corrections = reader.blob()?;
    let plaintext = reader.blob()?;
    let post_idat = if legacy {
        &PNG_IEND[..]
    } else {
        reader.blob()?
    };
    reader.finish()?;

    // Recreate DEFLATE stream
    let deflate_data = recreate_whole_deflate_stream(plaintext, corrections)
        .map_err(|e| format!("preflate recreate: {}", e))?;

    // Build zlib stream
    let adler = adler32(plaintext);
    let mut zlib_data = Vec::with_capacity(2 + deflate_data.len() + 4);
    zlib_data.extend_from_slice(zlib_header);
    zlib_data.extend_from_slice(&deflate_data);
    zlib_data.extend_from_slice(&adler.to_be_bytes());

    let total = idat_sizes
        .iter()
        .try_fold(0usize, |total, size| {
            total.checked_add(u32::from_le_bytes(*size) as usize)
        })
        .ok_or("IDAT 总长度溢出")?;
    if total != zlib_data.len() {
        return Err(format!(
            "IDAT 长度不符: expected {total}, got {}",
            zlib_data.len()
        ));
    }

    output.write_all(&PNG_SIG).map_err(|e| e.to_string())?;
    output.write_all(pre_idat).map_err(|e| e.to_string())?;
    // Rebuild IDAT chunks with same boundaries as original
    let mut offset = 0;
    for size in idat_sizes {
        let end = offset + u32::from_le_bytes(*size) as usize;
        let seg = &zlib_data[offset..end];
        output
            .write_all(&build_png_chunk(b"IDAT", seg))
            .map_err(|e| e.to_string())?;
        offset = end;
    }
    output.write_all(post_idat).map_err(|e| e.to_string())
}

fn validate_zlib_header(header: &[u8]) -> Result<(), String> {
    if header[0] & 0x0f != 8
        || header[0] >> 4 > 7
        || header[1] & 0x20 != 0
        || u16::from_be_bytes(header.try_into().unwrap()) % 31 != 0
    {
        return Err("PNG zlib 头无效或使用了预设字典".into());
    }
    Ok(())
}

fn write_len(output: &mut impl Write, len: usize) -> Result<(), String> {
    let len = u32::try_from(len).map_err(|_| "PNG 字段长度超过格式上限")?;
    output
        .write_all(&len.to_le_bytes())
        .map_err(|e| e.to_string())
}

fn write_blob(output: &mut impl Write, data: &[u8]) -> Result<(), String> {
    write_len(output, data.len())?;
    output.write_all(data).map_err(|e| e.to_string())
}

fn build_png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(data);
    let mut hasher = Crc32Hasher::new();
    hasher.update(chunk_type);
    hasher.update(data);
    chunk.extend_from_slice(&hasher.finalize().to_be_bytes());
    chunk
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

// ── main ──

const JPEG_MAGIC: [u8; 2] = [0xFF, 0xD8];

fn detect_format(cursor: &mut Cursor<&[u8]>) -> &'static str {
    let mut buf = [0u8; 8];
    if cursor.read_exact(&mut buf).is_err() {
        return "unknown";
    }
    if buf[..2] == JPEG_MAGIC {
        "jpeg"
    } else if buf[..8] == PNG_SIG {
        "png"
    } else {
        "unknown"
    }
}

fn encode(data: &[u8], output: &mut impl Write) -> Result<(), String> {
    let mut payload = Vec::new();
    let kind = match detect_format(&mut Cursor::new(data)) {
        "jpeg" => {
            encode_jpeg(data, &mut payload)?;
            container::JPEG
        }
        "png" => {
            encode_png(data, &mut payload)?;
            container::PNG
        }
        other => return Err(format!("不支持格式: {other}")),
    };
    container::encode(kind, data, &payload, output)
}

fn decode(data: &[u8], output: &mut impl Write) -> Result<(), String> {
    let container = container::parse(data)?;
    let mut checked = CheckedWriter::new(output, container.original_len);
    match container.kind {
        container::JPEG => decode_jpeg(container.payload, &mut checked)?,
        container::PNG => decode_png(container.payload, container.legacy, &mut checked)?,
        _ => unreachable!(), // Validated by container::parse.
    }
    checked.finish(container.original_hash)
}

fn run(cli: Cli) -> Result<(), String> {
    let input_data = std::fs::read(&cli.input)
        .map_err(|e| format!("无法读取输入 {}: {e}", cli.input.display()))?;
    let parent = cli
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".flimg-");
    #[cfg(unix)]
    {
        // Match File::create permissions for the published file (subject to umask).
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut output = builder
        .tempfile_in(parent)
        .map_err(|e| format!("无法在 {} 创建临时文件: {e}", parent.display()))?;
    match cli.mode.as_str() {
        "encode" => encode(&input_data, output.as_file_mut())?,
        "decode" => decode(&input_data, output.as_file_mut())?,
        _ => return Err("模式应为 'encode' 或 'decode'".into()),
    }
    output
        .flush()
        .and_then(|()| output.as_file().sync_data())
        .map_err(|e| format!("无法写入输出 {}: {e}", cli.output.display()))?;
    output
        .persist(&cli.output)
        .map_err(|e| format!("无法保存输出 {}: {}", cli.output.display(), e.error))?;
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}
