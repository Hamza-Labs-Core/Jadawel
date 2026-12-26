// SPDX-License-Identifier: MPL-2.0
use super::*;
use std::collections::HashMap;

fn legacy(b: &[u8], page: u16) -> String {
    let encoding = if page == 1256 {
        encoding_rs::WINDOWS_1256
    } else {
        encoding_rs::WINDOWS_1252
    };
    encoding.decode_without_bom_handling(b).0.into_owned()
}

// A CONTINUE that splits characters begins with a fresh compression flag.
// A split between strings or in formatting runs has no such flag.
struct Strings<'a, 'b> {
    part: Reader<'a>,
    records: &'b mut Reader<'a>,
}
impl Strings<'_, '_> {
    fn refill(&mut self) -> Result<()> {
        let (id, part) = self.records.record(false)?;
        if id != 0x3c || part.0.is_empty() {
            return Err(bad());
        }
        self.part = part;
        Ok(())
    }
    fn skip(&mut self, mut n: usize) -> Result<()> {
        while n > 0 {
            if self.part.0.is_empty() {
                self.refill()?
            }
            let step = n.min(self.part.0.len());
            self.part.take(step)?;
            n -= step;
        }
        Ok(())
    }
    fn text(&mut self, mut n: usize, mut wide: bool) -> Result<String> {
        if n > 32767 {
            return Err(limit());
        }
        let mut units = Vec::new();
        while n > 0 {
            if self.part.0.is_empty() {
                self.refill()?;
                wide = self.part.byte()? & 1 != 0
            }
            let width = if wide { 2 } else { 1 };
            let count = n.min(self.part.0.len() / width);
            if count == 0 {
                return Err(bad());
            }
            let bytes = self.part.take(count * width)?;
            if wide {
                units.extend(
                    bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|u| u16::from_le_bytes(*u)),
                )
            } else {
                units.extend(bytes.iter().copied().map(u16::from))
            }
            n -= count;
        }
        String::from_utf16(&units).map_err(|_| bad())
    }
    fn next(&mut self) -> Result<String> {
        if self.part.0.is_empty() {
            self.refill()?
        }
        let n = self.part.short()?;
        let flags = self.part.byte()?;
        let runs = if flags & 8 != 0 {
            usize::from(self.part.short()?)
        } else {
            0
        };
        let ext = if flags & 4 != 0 {
            self.part.long()? as usize
        } else {
            0
        };
        let text = self.text(n.into(), flags & 1 != 0)?;
        self.skip(runs * 4)?;
        self.skip(ext)?;
        Ok(text)
    }
}
pub(in crate::parser) fn parse(bytes: &[u8], title: &str, l: &SecurityLimits) -> Result<Workbook> {
    let data = cfb::workbook(bytes)?;
    let mut r = Reader(&data);
    let (id, mut bof) = r.record(false)?;
    let version = bof.short()?;
    if id != 0x809 || !matches!(version, 0x500 | 0x600) || bof.short()? != 5 {
        return Err(bad());
    }
    let unicode = version == 0x600;
    let mut page = 1252;
    let mut sheets = Vec::new();
    let mut imp = Import::new(title, SourceFormat::Xls, l);
    loop {
        let (id, mut v) = r.record(false)?;
        match id {
            10 => break,
            0x2f => return Err(bad()),
            0x42 => page = v.short()?,
            0x22 => imp.book.date_1904 = v.short()? != 0,
            0x85 => {
                if sheets.len() >= l.max_sheets {
                    return Err(limit());
                }
                let offset = v.long()? as usize;
                let state = v.byte()?;
                let kind = v.byte()?;
                let n = usize::from(v.byte()?);
                let name = if unicode {
                    v.unicode(n)?
                } else {
                    legacy(v.take(n)?, page)
                };
                sheets.push((offset, name, state, kind));
            }
            0xe0 => imp.style(u16at(v.0, 2)?)?,
            0x41e => {
                let key = v.short()?;
                let code = if unicode {
                    let n = v.short()?;
                    v.unicode(n.into())?
                } else {
                    let n = v.byte()?;
                    legacy(v.take(n.into())?, page)
                };
                imp.format(key, code)?;
            }
            0xfc => {
                v.long()?;
                let n = v.long()? as usize;
                if n > l.max_shared_strings {
                    return Err(limit());
                }
                let mut strings = Strings {
                    part: v,
                    records: &mut r,
                };
                for _ in 0..n {
                    imp.string(strings.next()?)?
                }
            }
            _ => {}
        }
    }
    let mut offsets = sheets.iter().map(|v| v.0).collect::<Vec<_>>();
    offsets.sort_unstable();
    if offsets.windows(2).any(|w| w[0] == w[1])
        || offsets.last().is_some_and(|&offset| offset >= data.len())
    {
        return Err(bad());
    }
    offsets.push(data.len());
    for (offset, name, state, kind) in sheets {
        if kind != 0 {
            continue;
        }
        let end = offsets
            .iter()
            .position(|&p| p == offset)
            .and_then(|i| offsets.get(i + 1))
            .ok_or_else(bad)?;
        let mut s = imp.sheet(&name)?;
        if state != 0 {
            s.visibility = Some(if state == 2 { "veryHidden" } else { "hidden" }.into())
        }
        worksheet(
            &mut imp,
            &mut s,
            data.get(offset..*end).ok_or_else(bad)?,
            unicode,
            page,
        )?;
        imp.book.sheets.push(s);
    }
    imp.finish()
}
fn worksheet(
    imp: &mut Import<'_>,
    s: &mut Sheet,
    data: &[u8],
    unicode: bool,
    page: u16,
) -> Result<()> {
    let mut r = Reader(data);
    let (id, bof) = r.record(false)?;
    if id != 0x809 || u16at(bof.0, 2)? != 16 {
        return Err(bad());
    }
    let mut pending = None;
    let mut object = None;
    let mut notes = HashMap::new();
    let mut depth = 0usize;
    loop {
        let (id, mut v) = r.record(false)?;
        if id == 0x809 {
            depth += 1;
            continue;
        }
        if depth > 0 {
            if id == 10 {
                depth -= 1
            }
            continue;
        }
        match id {
            10 => return Ok(()),
            0x23e => s.right_to_left = v.short()? & 64 != 0,
            0xe5 => {
                for _ in 0..v.short()? {
                    imp.merge(s, v.range(false, imp.limits)?)?
                }
            }
            0x1b8 => link(imp, s, v)?,
            0x5d if v.0.len() >= 8 => object = Some(u16at(v.0, 6)?),
            0x1b6 => {
                let n = u16at(v.0, 10)?;
                if let Some(key) = object.take().filter(|_| n != 0) {
                    let text = Strings {
                        part: Reader(&[]),
                        records: &mut r,
                    }
                    .text(n.into(), false)?;
                    imp.charge(text.len())?;
                    notes.insert(key, text);
                }
            }
            0x1c if unicode => {
                let pos = (v.index(false)?, v.index(false)?);
                v.short()?;
                if let Some(text) = notes.remove(&v.short()?) {
                    imp.note(s, pos, text)?
                }
            }
            0x207 => {
                if let Some((row, col)) = pending.take() {
                    let text = if unicode {
                        Strings {
                            part: v,
                            records: &mut r,
                        }
                        .next()?
                    } else {
                        let n = v.byte()?;
                        legacy(v.take(n.into())?, page)
                    };
                    imp.charge(text.len())?;
                    s.get_cell_mut(row, col).ok_or_else(bad)?.value = CellValue::text(text);
                }
            }
            0xbd | 0xbe => {
                let row = v.index(false)?;
                let mut col = v.index(false)?;
                while v.0.len() > 2 {
                    let xf = v.short()?;
                    let value = if id == 0xbd {
                        rk(v.long()?)?
                    } else {
                        CellValue::Empty
                    };
                    imp.put(s, (row, col), xf.into(), value, None)?;
                    col += 1;
                }
                if v.index(false)? + 1 != col {
                    return Err(bad());
                }
            }
            0x201 | 0x203 | 0x204 | 0x205 | 0x27e | 0xfd | 6 | 0xd6 => {
                let pos = (v.index(false)?, v.index(false)?);
                let xf = v.short()?;
                let mut formula = None;
                let value = match id {
                    0x201 => CellValue::Empty,
                    0x203 => CellValue::Number(v.float()?),
                    0x204 | 0xd6 => {
                        let n = usize::from(v.short()?);
                        CellValue::text(if unicode {
                            v.unicode(n)?
                        } else {
                            legacy(v.take(n)?, page)
                        })
                    }
                    0x205 => {
                        let b = v.byte()?;
                        if v.byte()? != 0 {
                            error(b)
                        } else {
                            CellValue::Bool(b != 0)
                        }
                    }
                    0x27e => rk(v.long()?)?,
                    0xfd => imp.shared(v.long()?)?,
                    6 => {
                        let result = v.take(8)?;
                        v.take(6)?;
                        let n = v.short()?;
                        let tokens = v.take(n.into())?;
                        if unicode {
                            formula = formula::decode(tokens, false)
                        }
                        if result[6..] == [255, 255] {
                            match result[0] {
                                0 => {
                                    pending = Some(pos);
                                    CellValue::Empty
                                }
                                1 => CellValue::Bool(result[2] != 0),
                                2 => error(result[2]),
                                _ => CellValue::Empty,
                            }
                        } else {
                            CellValue::Number(Reader(result).float()?)
                        }
                    }
                    _ => return Err(bad()),
                };
                imp.put(s, pos, xf.into(), value, formula)?;
            }
            _ => {}
        }
    }
}
fn link(imp: &mut Import<'_>, s: &mut Sheet, mut v: Reader<'_>) -> Result<()> {
    let range = v.range(false, imp.limits)?;
    v.take(20)?;
    let flags = v.long()?;
    if flags & 16 != 0 {
        v.wide()?;
    }
    if flags & 128 != 0 {
        v.wide()?;
    }
    let external = flags & 1 != 0;
    let mut target = String::new();
    if external {
        if flags & 256 != 0 {
            target = v.wide()?
        } else {
            let moniker = v.take(16)?;
            if moniker[..4] != [0xe0, 0xc9, 0xea, 0x79] {
                return Ok(());
            }
            let n = v.long()? as usize;
            let bytes = v.take(n)?;
            let end = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .position(|u| *u == [0, 0])
                .map_or(n, |i| i * 2);
            target = utf16(&bytes[..end])?;
        }
    }
    if flags & 8 != 0 {
        if external {
            target.push('#')
        }
        target.push_str(&v.wide()?);
    }
    target.retain(|c| c != '\0');
    imp.link(s, range, target, external)
}
