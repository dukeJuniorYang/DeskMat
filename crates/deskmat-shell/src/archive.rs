//! 标准库实现的 STORE-only ZIP 读写（不压缩），用于诊断快照导出（ADR-0002）。
//!
//! 按 ADR-0002 的归档决策：不引入 `zip` / `flate2`，归档仅使用 STORE（方法 0）存储，
//! 由本模块自行完成 CRC32、本地文件头、中央目录与 EOCD。诊断快照体积很小，
//! 不做 deflate 压缩是可接受的取舍。

use std::io;
use std::path::Path;

/// 单个归档条目：归档内文件名与原始字节内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// 归档内文件名（使用 `/` 分隔，UTF-8 编码）。
    pub name: String,
    /// 原始（未压缩）内容字节。
    pub data: Vec<u8>,
}

/// 把条目列表打包为 STORE-only ZIP 字节流。
///
/// 所有条目以方法 0（STORE）写入；文件名按 UTF-8 标注。时间戳固定为 DOS 1980-01-01，
/// 诊断快照不依赖条目时间戳，避免引入日期换算代码。
pub fn write_zip(entries: &[ZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central: Vec<CentralRecord> = Vec::new();

    for entry in entries {
        let name_bytes = entry.name.as_bytes();
        let crc = crc32(&entry.data);
        let local_offset = out.len() as u32;

        // 本地文件头。
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // 所需版本
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 标志位
        out.extend_from_slice(&0u16.to_le_bytes()); // 压缩方法：STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // DOS 时间
        out.extend_from_slice(&0x0021u16.to_le_bytes()); // DOS 日期：1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // 额外字段长度
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&entry.data);

        central.push(CentralRecord {
            name: entry.name.clone(),
            crc,
            size: entry.data.len() as u32,
            local_offset,
        });
    }

    let cd_offset = out.len() as u32;

    // 中央目录记录。
    for record in &central {
        let name_bytes = record.name.as_bytes();
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // 制作版本
        out.extend_from_slice(&20u16.to_le_bytes()); // 所需版本
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 标志位
        out.extend_from_slice(&0u16.to_le_bytes()); // 压缩方法：STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // DOS 时间
        out.extend_from_slice(&0x0021u16.to_le_bytes()); // DOS 日期：1980-01-01
        out.extend_from_slice(&record.crc.to_le_bytes());
        out.extend_from_slice(&record.size.to_le_bytes());
        out.extend_from_slice(&record.size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // 额外字段长度
        out.extend_from_slice(&0u16.to_le_bytes()); // 注释长度
        out.extend_from_slice(&0u16.to_le_bytes()); // 起始磁盘号
        out.extend_from_slice(&0u16.to_le_bytes()); // 内部属性
        out.extend_from_slice(&0u32.to_le_bytes()); // 外部属性
        out.extend_from_slice(&record.local_offset.to_le_bytes());
        out.extend_from_slice(name_bytes);
    }

    let cd_size = out.len() as u32 - cd_offset;

    // 中央目录结束记录（EOCD）。
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // 磁盘号
    out.extend_from_slice(&0u16.to_le_bytes()); // 中央目录所在磁盘
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // 注释长度

    out
}

/// 从 ZIP 字节流读回条目，逐条校验 CRC32 与内容。
///
/// 仅支持本模块写入的 STORE-only ZIP；遇到损坏的头、偏移越界或 CRC 不匹配时
/// 返回 [`io::Error`]。仅在测试链路中用于往返校验，故按 `cfg(test)` 编译。
#[cfg(test)]
pub fn read_zip(bytes: &[u8]) -> io::Result<Vec<ZipEntry>> {
    let eocd = find_eocd(bytes)?;
    let total_entries = read_u16(bytes, eocd + 10)? as usize;
    let cd_offset = read_u32(bytes, eocd + 16)? as usize;

    let mut offset = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);

    for _ in 0..total_entries {
        let signature = read_u32(bytes, offset)?;
        if signature != 0x0201_4b50 {
            return Err(io::Error::other("中央目录记录签名不匹配"));
        }

        let method = read_u16(bytes, offset + 10)?;
        if method != 0 {
            return Err(io::Error::other("仅支持 STORE 条目"));
        }

        let crc = read_u32(bytes, offset + 16)?;
        let size = read_u32(bytes, offset + 24)? as usize;
        let name_len = read_u16(bytes, offset + 28)? as usize;
        let extra_len = read_u16(bytes, offset + 30)? as usize;
        let comment_len = read_u16(bytes, offset + 32)? as usize;
        let local_offset = read_u32(bytes, offset + 42)? as usize;

        let name_start = offset + 46;
        let name = read_name(bytes, name_start, name_len)?;

        let data = read_local_entry(bytes, local_offset, size)?;
        let actual_crc = crc32(&data);
        if actual_crc != crc {
            return Err(io::Error::other(format!(
                "条目 {name} CRC32 不匹配：期望 {crc:#010x}，实际 {actual_crc:#010x}"
            )));
        }

        entries.push(ZipEntry { name, data });
        offset = name_start + name_len + extra_len + comment_len;
    }

    Ok(entries)
}

/// 把条目打包为 ZIP 并写入指定文件。
pub fn write_zip_file(entries: &[ZipEntry], dest: &Path) -> io::Result<()> {
    let bytes = write_zip(entries);
    std::fs::write(dest, bytes)
}

/// 中央目录内的单条记录（写盘时使用）。
struct CentralRecord {
    name: String,
    crc: u32,
    size: u32,
    local_offset: u32,
}

/// 定位 EOCD（中央目录结束记录）的起始偏移。
#[cfg(test)]
fn find_eocd(bytes: &[u8]) -> io::Result<usize> {
    let min_len = 22;
    if bytes.len() < min_len {
        return Err(io::Error::other("ZIP 字节流过短"));
    }
    let start = bytes.len() - min_len;
    (start..bytes.len())
        .rev()
        .find(|&i| {
            read_u32(bytes, i)
                .map(|v| v == 0x0605_4b50)
                .unwrap_or(false)
        })
        .ok_or_else(|| io::Error::other("未找到 EOCD 记录"))
}

/// 从本地文件头读回条目内容。
#[cfg(test)]
fn read_local_entry(bytes: &[u8], offset: usize, size: usize) -> io::Result<Vec<u8>> {
    let signature = read_u32(bytes, offset)?;
    if signature != 0x0403_4b50 {
        return Err(io::Error::other("本地文件头签名不匹配"));
    }
    let name_len = read_u16(bytes, offset + 26)? as usize;
    let extra_len = read_u16(bytes, offset + 28)? as usize;
    let data_start = offset + 30 + name_len + extra_len;
    let data_end = data_start
        .checked_add(size)
        .ok_or_else(|| io::Error::other("条目内容越界"))?;
    if data_end > bytes.len() {
        return Err(io::Error::other("条目内容越界"));
    }
    Ok(bytes[data_start..data_end].to_vec())
}

#[cfg(test)]
fn read_name(bytes: &[u8], start: usize, len: usize) -> io::Result<String> {
    let end = start
        .checked_add(len)
        .ok_or_else(|| io::Error::other("文件名长度越界"))?;
    if end > bytes.len() {
        return Err(io::Error::other("文件名长度越界"));
    }
    String::from_utf8(bytes[start..end].to_vec())
        .map_err(|_| io::Error::other("文件名不是合法 UTF-8"))
}

#[cfg(test)]
fn read_u16(bytes: &[u8], offset: usize) -> io::Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| io::Error::other("偏移越界"))?;
    if end > bytes.len() {
        return Err(io::Error::other("偏移越界"));
    }
    Ok(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
}

#[cfg(test)]
fn read_u32(bytes: &[u8], offset: usize) -> io::Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| io::Error::other("偏移越界"))?;
    if end > bytes.len() {
        return Err(io::Error::other("偏移越界"));
    }
    Ok(u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]))
}

/// IEEE 802.3 CRC32（多项式 0xEDB88320）。
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc ^ 0xffff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_known_vector() {
        // 标准校验向量："123456789" 的 CRC32 为 0xCBF43926。
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn round_trip_entries_and_content() -> io::Result<()> {
        let entries = vec![
            ZipEntry {
                name: "snapshot.json".to_string(),
                data: br#"{"app_version":"0.1.0"}"#.to_vec(),
            },
            ZipEntry {
                name: "logs/deskmat-2026-12-26.log".to_string(),
                data: "line one\nline two\n".as_bytes().to_vec(),
            },
            ZipEntry {
                name: "reports/empty.txt".to_string(),
                data: Vec::new(),
            },
        ];

        let bytes = write_zip(&entries);
        let read_back = read_zip(&bytes)?;

        assert_eq!(read_back.len(), entries.len());
        for (expected, actual) in entries.iter().zip(read_back.iter()) {
            assert_eq!(actual.name, expected.name);
            assert_eq!(actual.data, expected.data);
        }
        Ok(())
    }

    #[test]
    fn read_reports_crc_mismatch_on_tamper() {
        let entries = vec![ZipEntry {
            name: "a.txt".to_string(),
            data: b"hello".to_vec(),
        }];
        let mut bytes = write_zip(&entries);
        // 本地头固定 30 字节 + 文件名长度，其后才是条目内容；翻转首个数据字节。
        let data_start = 30 + entries[0].name.len();
        bytes[data_start] ^= 0xff;
        assert!(read_zip(&bytes).is_err());
    }
}
