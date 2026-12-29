//! Common release downloads and archive reader for the desktop and kernel updaters.
//! Each caller owns its payload selection and uncompressed size limits.

use std::borrow::Cow;
use std::io::Read;

pub(crate) enum Release {
    Desktop,
    Kernel,
}

impl Release {
    /// Retry transport and gateway failures once. Only the desktop metadata
    /// endpoints also retry HTTP rate-limit and access responses.
    pub(crate) fn get(
        self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), String> {
        let getter = aether_sys::WinHttpGet;
        let first = getter.get_raw_capped_via(url, headers, timeout_ms, max_body, proxy);
        let retry = match &first {
            Err(_) | Ok((502..=504, _, _)) => true,
            Ok((403 | 429, _, _)) => matches!(self, Self::Desktop),
            _ => false,
        };
        let result = if retry {
            let limit = match self {
                Self::Desktop => 6_000,
                Self::Kernel => 8_000,
            };
            getter
                .get_raw_direct_capped(url, headers, timeout_ms.min(limit), max_body)
                .or(first)
        } else {
            first
        };
        result.map(|(status, _, body)| (status, body))
    }
}

pub(crate) fn normalize_sha256(raw: &str) -> Option<String> {
    let value = raw.trim();
    let digest = match value.split_once(':') {
        Some((scheme, digest)) if scheme.eq_ignore_ascii_case("sha256") => digest.trim(),
        _ => value,
    };
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| digest.to_ascii_lowercase())
}

#[derive(Debug, Clone)]
pub(crate) struct ZipEntry {
    pub(crate) full_name: String,
    pub(crate) flags: u16,
    method: u16,
    crc32: u32,
    comp_size: u64,
    pub(crate) uncomp_size: u64,
    local_offset: u64,
}

impl ZipEntry {
    pub(crate) fn base_name(&self) -> &str {
        self.full_name.rsplit('/').next().unwrap_or_default()
    }
}

/// Sizes come from the central directory so entries with a trailing data
/// descriptor and zeroed sizes in the local header work as well.
pub(crate) fn parse_zip_entries(zip: &[u8]) -> Result<Vec<ZipEntry>, String> {
    let eocd = find_eocd(zip).ok_or_else(|| "更新包不是有效的 ZIP 压缩包".to_string())?;
    let disk_no = read_u16(zip, eocd + 4)?;
    let cd_disk = read_u16(zip, eocd + 6)?;
    let disk_count = read_u16(zip, eocd + 8)?;
    let count = read_u16(zip, eocd + 10)?;
    let cd_size = read_u32(zip, eocd + 12)?;
    let cd_offset = read_u32(zip, eocd + 16)?;
    if disk_no != 0
        || cd_disk != 0
        || disk_count != count
        || count == 0xFFFF
        || cd_size == u32::MAX
        || cd_offset == u32::MAX
    {
        return Err("更新包不支持多卷或 ZIP64 格式".to_string());
    }
    let cd_start = cd_offset as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .ok_or_else(|| "更新包中央目录大小溢出".to_string())?;
    if cd_end > eocd || cd_end > zip.len() {
        return Err("更新包中央目录超出压缩包范围".to_string());
    }

    let mut out = Vec::with_capacity((count as usize).min(8192));
    let mut cursor = cd_start;
    for _ in 0..count {
        if cursor >= cd_end || read_u32(zip, cursor)? != 0x0201_4b50 {
            return Err("更新包 ZIP 中央目录损坏".to_string());
        }
        let flags = read_u16(zip, cursor + 8)?;
        let method = read_u16(zip, cursor + 10)?;
        let crc32 = read_u32(zip, cursor + 16)?;
        let comp_size = read_u32(zip, cursor + 20)? as u64;
        let uncomp_size = read_u32(zip, cursor + 24)? as u64;
        let name_len = read_u16(zip, cursor + 28)? as usize;
        let extra_len = read_u16(zip, cursor + 30)? as usize;
        let comment_len = read_u16(zip, cursor + 32)? as usize;
        let disk_start = read_u16(zip, cursor + 34)?;
        let local_offset = read_u32(zip, cursor + 42)? as u64;
        let entry_end = cursor
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(|| "更新包 ZIP 条目长度溢出".to_string())?;
        if entry_end > cd_end || disk_start != 0 {
            return Err("更新包 ZIP 条目被截断或跨盘".to_string());
        }
        let name_bytes = zip
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "更新包 ZIP 条目名被截断".to_string())?;
        let full_name = String::from_utf8_lossy(name_bytes).replace('\\', "/");
        out.push(ZipEntry {
            full_name,
            flags,
            method,
            crc32,
            comp_size,
            uncomp_size,
            local_offset,
        });
        cursor = entry_end;
    }
    Ok(out)
}

pub(crate) fn read_zip_entry<'a>(
    zip: &'a [u8],
    entry: &ZipEntry,
    limit: u64,
) -> Result<Cow<'a, [u8]>, String> {
    if entry.flags & 1 != 0 {
        return Err("encrypted zip entries are not supported".to_string());
    }
    if entry.comp_size == 0xFFFF_FFFF
        || entry.uncomp_size == 0xFFFF_FFFF
        || entry.local_offset == 0xFFFF_FFFF
    {
        return Err("不支持 ZIP64 条目".to_string());
    }
    if entry.uncomp_size > limit {
        return Err("更新包条目超出解压大小上限".to_string());
    }
    let local_off = usize::try_from(entry.local_offset).map_err(|_| "ZIP 偏移溢出".to_string())?;
    let comp_len = usize::try_from(entry.comp_size).map_err(|_| "ZIP 大小溢出".to_string())?;
    if read_u32(zip, local_off)? != 0x0403_4b50 {
        return Err("ZIP 本地文件头损坏".to_string());
    }
    let l_name = read_u16(zip, local_off + 26)? as usize;
    let l_extra = read_u16(zip, local_off + 28)? as usize;
    let start = local_off
        .checked_add(30 + l_name + l_extra)
        .ok_or_else(|| "ZIP 偏移溢出".to_string())?;
    let end = start
        .checked_add(comp_len)
        .ok_or_else(|| "ZIP 大小溢出".to_string())?;
    let data = zip
        .get(start..end)
        .ok_or_else(|| "ZIP 条目数据被截断".to_string())?;
    let out = match entry.method {
        0 => Cow::Borrowed(data),
        8 => {
            let mut out = Vec::new();
            let dec = flate2::read::DeflateDecoder::new(data);
            dec.take(entry.uncomp_size + 1)
                .read_to_end(&mut out)
                .map_err(|e| format!("解压更新包失败：{e}"))?;
            Cow::Owned(out)
        }
        other => return Err(format!("不支持的 ZIP 压缩方式：{other}")),
    };
    if out.len() as u64 != entry.uncomp_size {
        return Err("更新包条目解压后大小与目录记录不一致".to_string());
    }
    if crc32(&out) != entry.crc32 {
        return Err("更新包条目 CRC32 校验失败".to_string());
    }
    Ok(out)
}

fn find_eocd(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 {
        return None;
    }
    let min = zip.len().saturating_sub(22 + 65_535);
    let mut i = zip.len() - 22;
    loop {
        if zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]) {
            // EOCD comment length must reach exactly EOF: prevents matching a
            // fake `PK\x05\x06` signature inside a ZIP comment or entry data.
            let clen = u16::from_le_bytes([zip[i + 20], zip[i + 21]]) as usize;
            if i + 22 + clen == zip.len() {
                return Some(i);
            }
        }
        if i == min {
            return None;
        }
        i -= 1;
    }
}

fn read_u16(buf: &[u8], at: usize) -> Result<u16, String> {
    let b = buf
        .get(at..at + 2)
        .ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(buf: &[u8], at: usize) -> Result<u32, String> {
    let b = buf
        .get(at..at + 4)
        .ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

#[cfg(test)]
pub(crate) fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = Vec::new();
    let mut cd = Vec::new();
    for (name, data) in entries {
        let offset = zip.len() as u32;
        let name_bytes = name.as_bytes();
        let size = data.len() as u32;
        let crc = crc32(data);

        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&size.to_le_bytes());
        zip.extend_from_slice(&size.to_le_bytes());
        zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name_bytes);
        zip.extend_from_slice(data);

        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0x0800u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&size.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }
    let cd_offset = zip.len() as u32;
    let cd_size = cd.len() as u32;
    zip.extend_from_slice(&cd);
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    zip.extend_from_slice(&cd_size.to_le_bytes());
    zip.extend_from_slice(&cd_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}
