// SPDX-License-Identifier: MPL-2.0
//! Read only the workbook stream. Sector numbers are checked against the physical
//! file, including while walking the DIFAT and the root's mini stream.
use super::*;
use std::collections::HashSet;
const END: u32 = 0xffff_fffe;
fn sector(data: &[u8], size: usize, id: u32) -> Result<&[u8]> {
    let start = (id as usize).checked_mul(size).ok_or_else(bad)?;
    data.get(start..)
        .and_then(|s| s.get(..size))
        .ok_or_else(bad)
}
fn chain(data: &[u8], size: usize, fat: &[u32], mut id: u32, max: usize) -> Result<Vec<u8>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while id != END {
        if !seen.insert(id) || out.len() >= max {
            return Err(bad());
        }
        out.extend_from_slice(sector(data, size, id)?);
        id = *fat.get(id as usize).ok_or_else(bad)?;
    }
    Ok(out)
}
fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| u32::from_le_bytes(*v))
}
fn stream(entry: &[u8], data: &[u8], size: usize, fat: &[u32]) -> Result<Vec<u8>> {
    let len = usize::try_from(u64::from_le_bytes(array(entry, 120)?)).map_err(|_| bad())?;
    let mut bytes = chain(data, size, fat, u32at(entry, 116)?, len)?;
    if bytes.len() < len {
        return Err(bad());
    }
    bytes.truncate(len);
    Ok(bytes)
}
pub(super) fn workbook(header: &[u8]) -> Result<Vec<u8>> {
    let size = match (u16at(header, 26)?, u16at(header, 30)?) {
        (3, 9) => 512,
        (4, 12) => 4096,
        _ => return Err(bad()),
    };
    if u16at(header, 28)? != 0xfffe || u16at(header, 32)? != 6 || u32at(header, 56)? != 4096 {
        return Err(bad());
    }
    let data = header.get(size..).ok_or_else(bad)?;
    let count = u32at(header, 44)? as usize;
    if count == 0 || count > data.len() / size {
        return Err(bad());
    }
    let mut ids = words(&header[76..512]).take(count).collect::<Vec<_>>();
    let mut next = u32at(header, 68)?;
    let mut seen = HashSet::new();
    while ids.len() < count {
        if !seen.insert(next) {
            return Err(bad());
        }
        let block = sector(data, size, next)?;
        ids.extend(words(&block[..size - 4]).take(count - ids.len()));
        next = u32at(block, size - 4)?;
    }
    let mut fat = Vec::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(bad());
        }
        fat.extend(words(sector(data, size, id)?));
    }
    let dir = chain(data, size, &fat, u32at(header, 48)?, data.len())?;
    let mut entries = dir.as_chunks::<128>().0.iter();
    let root = entries.next().filter(|e| e[66] == 5).ok_or_else(bad)?;
    for e in entries.filter(|e| e[66] == 2) {
        let n = u16at(e, 64)? as usize;
        if !(2..=64).contains(&n) {
            return Err(bad());
        }
        let name = utf16(&e[..n - 2])?;
        if !name.eq_ignore_ascii_case("Workbook") && !name.eq_ignore_ascii_case("Book") {
            continue;
        }
        if u32at(e, 120)? >= 4096 {
            return stream(e, data, size, &fat);
        }
        let mini = stream(root, data, size, &fat)?;
        let table = chain(data, size, &fat, u32at(header, 60)?, data.len())?;
        return stream(e, &mini, 64, &words(&table).collect::<Vec<_>>());
    }
    Err(bad())
}
