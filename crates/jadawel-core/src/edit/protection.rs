// SPDX-License-Identifier: MPL-2.0
//! Excel stores denied actions. In the editor a checked permission always means allowed.
use super::{EditSession, JadawelError, Result, Sheet};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha512};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetPermission {
    SelectLockedCells,
    SelectUnlockedCells,
    FormatCells,
    FormatColumns,
    FormatRows,
    InsertColumns,
    InsertRows,
    InsertHyperlinks,
    DeleteColumns,
    DeleteRows,
    Sort,
    AutoFilter,
    PivotTables,
    Objects,
    Scenarios,
}
impl SheetPermission {
    pub const ALL: [Self; 15] = [
        Self::SelectLockedCells,
        Self::SelectUnlockedCells,
        Self::FormatCells,
        Self::FormatColumns,
        Self::FormatRows,
        Self::InsertColumns,
        Self::InsertRows,
        Self::InsertHyperlinks,
        Self::DeleteColumns,
        Self::DeleteRows,
        Self::Sort,
        Self::AutoFilter,
        Self::PivotTables,
        Self::Objects,
        Self::Scenarios,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::SelectLockedCells => "selectLockedCells",
            Self::SelectUnlockedCells => "selectUnlockedCells",
            Self::FormatCells => "formatCells",
            Self::FormatColumns => "formatColumns",
            Self::FormatRows => "formatRows",
            Self::InsertColumns => "insertColumns",
            Self::InsertRows => "insertRows",
            Self::InsertHyperlinks => "insertHyperlinks",
            Self::DeleteColumns => "deleteColumns",
            Self::DeleteRows => "deleteRows",
            Self::Sort => "sort",
            Self::AutoFilter => "autoFilter",
            Self::PivotTables => "pivotTables",
            Self::Objects => "objects",
            Self::Scenarios => "scenarios",
        }
    }
}

type Attributes = Vec<(String, String)>;
fn value<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}
impl Sheet {
    pub fn allows(&self, action: SheetPermission) -> bool {
        if !self.protected {
            return true;
        }
        use SheetPermission::*;
        match self
            .protection
            .as_ref()
            .and_then(|a| value(a, action.name()))
        {
            Some(v) => v == "0" || v.eq_ignore_ascii_case("false"),
            None => matches!(
                action,
                SelectLockedCells | SelectUnlockedCells | Objects | Scenarios
            ),
        }
    }
}

pub(super) fn denied() -> JadawelError {
    JadawelError::MalformedContent("This action is disabled on a protected sheet.".into())
}
fn wrong() -> JadawelError {
    JadawelError::MalformedContent("Incorrect or unsupported protection password.".into())
}

const SHEET_KEYS: [&str; 5] = [
    "password",
    "algorithmName",
    "hashValue",
    "saltValue",
    "spinCount",
];
const BOOK_KEYS: [&str; 5] = [
    "workbookPassword",
    "workbookAlgorithmName",
    "workbookHashValue",
    "workbookSaltValue",
    "workbookSpinCount",
];

// ECMA-376 password verifier for worksheet and workbook protection.
fn digest(password: &str, salt: &[u8], rounds: u32) -> String {
    let mut hasher = Sha512::new();
    hasher.update(salt);
    for unit in password.encode_utf16() {
        hasher.update(unit.to_le_bytes());
    }
    let mut hash = hasher.finalize();
    for i in 0..rounds {
        hash = Sha512::new()
            .chain_update(hash)
            .chain_update(i.to_le_bytes())
            .finalize();
    }
    STANDARD.encode(hash)
}

fn legacy(password: &str) -> u16 {
    let rotate = |n: u16| ((n << 1) & 0x7fff) | (n >> 14);
    let mut hash = 0;
    let mut len = 0;
    for unit in password
        .encode_utf16()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let [lo, hi] = unit.to_le_bytes();
        hash = rotate(hash) ^ u16::from(if lo == 0 { hi } else { lo });
        len += 1;
    }
    rotate(hash) ^ len ^ 0xce4b
}

fn verify(attrs: &[(String, String)], keys: [&str; 5], password: &str) -> Result<()> {
    let [old, algorithm, hash, salt, count] = keys.map(|k| value(attrs, k));
    if password.len() > 1024 {
        return Err(wrong());
    }
    let valid = match (algorithm, hash, salt, count) {
        (None, None, None, None) => {
            old.is_none_or(|v| u16::from_str_radix(v, 16) == Ok(legacy(password)))
        }
        (Some("SHA-512"), Some(expected), Some(encoded), Some(rounds)) if encoded.len() <= 1024 => {
            let salt = STANDARD.decode(encoded).map_err(|_| wrong())?;
            let rounds = rounds
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= 1_000_000)
                .ok_or_else(wrong)?;
            digest(password, &salt, rounds) == expected
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(wrong())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn add_password(attrs: &mut Attributes, keys: [&str; 5], password: &str) -> Result<()> {
    if password.is_empty() {
        return Ok(());
    }
    if password.encode_utf16().count() > 255 {
        return Err(JadawelError::MalformedContent(
            "Password exceeds 255 characters.".into(),
        ));
    }
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| wrong())?;
    let rounds = 100_000;
    let fields = [
        "SHA-512".to_owned(),
        digest(password, &salt, rounds),
        STANDARD.encode(salt),
        rounds.to_string(),
    ];
    attrs.extend(keys.into_iter().skip(1).map(str::to_owned).zip(fields));
    Ok(())
}

impl EditSession {
    pub fn structure_protected(&self) -> bool {
        self.wb.structure_locked
    }

    pub(crate) fn check_permission(&self, index: usize, action: SheetPermission) -> Result<()> {
        self.check_coords(index, 0, 0)?;
        if self.wb.sheets[index].allows(action) {
            Ok(())
        } else {
            Err(denied())
        }
    }
    pub(super) fn require_unprotected(&self, index: usize) -> Result<()> {
        self.check_coords(index, 0, 0)?;
        if self.wb.sheets[index].protected {
            Err(denied())
        } else {
            Ok(())
        }
    }
    pub fn can_select(&self, index: usize, row: u32, col: u32) -> bool {
        let Some(sheet) = self.wb.sheets.get(index) else {
            return false;
        };
        if !sheet.protected {
            return true;
        }
        let id = super::format::base_style(&self.wb, sheet, row, col);
        sheet.allows(if self.wb.style(id).unlocked {
            SheetPermission::SelectUnlockedCells
        } else {
            SheetPermission::SelectLockedCells
        })
    }

    // Restoring an earlier workbook snapshot would bypass the password.
    fn protection_changed(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.history_bytes = 0;
        self.revision = self.alloc_revision();
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn protect_sheet(
        &mut self,
        index: usize,
        allowed: &[SheetPermission],
        password: &str,
    ) -> Result<()> {
        self.ensure_editable()?;
        if self.in_step {
            return Err(denied());
        }
        self.require_unprotected(index)?;
        let mut attrs = vec![("sheet".into(), "1".into())];
        for action in SheetPermission::ALL {
            attrs.push((
                action.name().into(),
                u8::from(!allowed.contains(&action)).to_string(),
            ));
        }
        add_password(&mut attrs, SHEET_KEYS, password)?;
        let sheet = &mut self.wb.sheets[index];
        sheet.protected = true;
        sheet.protection = Some(attrs);
        self.protection_changed();
        Ok(())
    }

    pub fn unprotect_sheet(&mut self, index: usize, password: &str) -> Result<()> {
        self.ensure_editable()?;
        if self.in_step {
            return Err(denied());
        }
        self.check_coords(index, 0, 0)?;
        let sheet = &mut self.wb.sheets[index];
        if !sheet.protected {
            return Ok(());
        }
        verify(
            sheet.protection.as_ref().ok_or_else(wrong)?,
            SHEET_KEYS,
            password,
        )?;
        sheet.protected = false;
        sheet.protection = None;
        self.protection_changed();
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn protect_structure(&mut self, password: &str) -> Result<()> {
        self.ensure_editable()?;
        if self.in_step {
            return Err(denied());
        }
        self.check_structure()?;
        let mut attrs = self.wb.workbook_protection.clone().unwrap_or_default();
        // Window and structure protection share one password in Excel.
        if matches!(value(&attrs, "lockWindows"), Some("true" | "1" | "TRUE")) {
            verify(&attrs, BOOK_KEYS, password)?;
        }
        attrs.retain(|(key, _)| key != "lockStructure" && !BOOK_KEYS.contains(&key.as_str()));
        attrs.push(("lockStructure".into(), "1".into()));
        add_password(&mut attrs, BOOK_KEYS, password)?;
        self.wb.workbook_protection = Some(attrs);
        self.wb.structure_locked = true;
        self.protection_changed();
        Ok(())
    }
    pub fn unprotect_structure(&mut self, password: &str) -> Result<()> {
        self.ensure_editable()?;
        if self.in_step {
            return Err(denied());
        }
        if !self.structure_protected() {
            return Ok(());
        }
        let mut attrs = self.wb.workbook_protection.clone().ok_or_else(wrong)?;
        verify(&attrs, BOOK_KEYS, password)?;
        let keep_password = matches!(value(&attrs, "lockWindows"), Some("true" | "1" | "TRUE"));
        attrs.retain(|(key, _)| {
            key != "lockStructure" && (keep_password || !BOOK_KEYS.contains(&key.as_str()))
        });
        self.wb.workbook_protection = (!attrs.is_empty()).then_some(attrs);
        self.wb.structure_locked = false;
        self.protection_changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_password_verifiers_and_bad_metadata() {
        assert_eq!(legacy("password"), 0x83af);
        assert_eq!(digest("كتاب🔐",&[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15],7),"qddadBG19ELZVoQFJYjmepSJaDlxcLDhjw1l4Sczw3oxPFJrvR49CzQfUCIntJoUAYDeQxp9/p6OOiU/j1TuUg==");
        let mut attrs = vec![("password".into(), "83AF".into())];
        assert!(verify(&attrs, SHEET_KEYS, "password").is_ok());
        assert!(verify(&attrs, SHEET_KEYS, "Password").is_err());
        attrs.push(("spinCount".into(), "4294967295".into()));
        assert!(verify(&attrs, SHEET_KEYS, "password").is_err());
    }
}
