// SPDX-License-Identifier: MPL-2.0
//! Non-executable sheet metadata. No expressions, loops, file access or host callbacks.
use super::*;
use crate::validation::{ListItem, Picked};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

const SCRIPTS: &str = "_JadawelActionsV1_";
const MAX_ACTIONS: usize = 128;
const MAX_WORK: u64 = 100_000;
pub(super) const MAX_BYTES: usize = 24 * 1024;
const CHUNK: usize = 240;

fn invalid() -> JadawelError {
    JadawelError::MalformedContent("Invalid or oversized sheet actions".into())
}

// Defined-name string constants are limited to 255 characters. Base64 also
// keeps cell references in text out of Excel's reference rewriting.
pub(super) fn encode(value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| invalid())?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(STANDARD.encode(bytes))
}
pub(super) fn store(sheet: &mut Sheet, prefix: &str, encoded: &str) {
    let key = prefix.to_ascii_lowercase();
    sheet.local_names.retain(|n, _| !n.starts_with(prefix));
    sheet.hidden_names.retain(|n| !n.starts_with(&key));
    for (i, part) in encoded.as_bytes().chunks(CHUNK).enumerate() {
        let name = format!("{prefix}{i:03}");
        sheet.hidden_names.insert(name.to_ascii_lowercase());
        sheet
            .local_names
            .insert(name, format!("\"{}\"", String::from_utf8_lossy(part)));
    }
}
pub(super) fn read<T: serde::de::DeserializeOwned>(
    sheet: &Sheet,
    prefix: &str,
) -> Result<Option<T>> {
    let mut encoded = String::new();
    for (i, (name, value)) in sheet
        .local_names
        .iter()
        .filter(|(n, _)| n.starts_with(prefix))
        .enumerate()
    {
        if *name != format!("{prefix}{i:03}")
            || value.len() > CHUNK + 2
            || encoded.len() > MAX_BYTES * 4 / 3
        {
            return Err(invalid());
        }
        let part = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .ok_or_else(invalid)?;
        if part.is_empty() {
            return Err(invalid());
        }
        encoded.push_str(part);
    }
    if encoded.is_empty() {
        return Ok(None);
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid())
}

/// Recorded values are already parsed. Replaying them never interprets a
/// string as a formula, regardless of locale or the leading character.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Scalar {
    Text(String),
    Number(f64),
    Bool(bool),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SheetAction {
    Set {
        row: u32,
        col: u32,
        value: Scalar,
    },
    Clear {
        area: [u32; 4],
    },
    Format {
        area: [u32; 4],
        bold: Option<bool>,
        italic: Option<bool>,
    },
    SortRows {
        first: u32,
        last: u32,
        key: u32,
        descending: bool,
    },
}

impl SheetAction {
    fn work(&self) -> Result<u64> {
        let (row, col) = match self {
            Self::Set { row, col, .. } => (*row, *col),
            Self::Clear { area } | Self::Format { area, .. } => (area[2], area[3]),
            Self::SortRows { last, key, .. } => (*last, *key),
        };
        if row >= MAX_EXCEL_ROWS || col >= MAX_EXCEL_COLS {
            return Err(invalid());
        }
        match self {
            Self::Set { value, .. } => {
                match value {
                    Scalar::Text(s) if s.len() > 8192 => return Err(invalid()),
                    Scalar::Number(n) if !n.is_finite() => return Err(invalid()),
                    _ => (),
                }
                Ok(1)
            }
            Self::Clear { area: [r, c, y, x] }
            | Self::Format {
                area: [r, c, y, x], ..
            } => {
                let height = u64::from(y.checked_sub(*r).ok_or_else(invalid)?) + 1;
                let width = u64::from(x.checked_sub(*c).ok_or_else(invalid)?) + 1;
                height.checked_mul(width).ok_or_else(invalid)
            }
            Self::SortRows { first, last, .. } => {
                Ok(u64::from(last.checked_sub(*first).ok_or_else(invalid)?) + 1)
            }
        }
    }

    fn apply(&self, edit: &mut EditSession, sheet: usize) -> Result<()> {
        match self {
            Self::Set { row, col, value } => {
                let value = match value {
                    Scalar::Text(s) => CellValue::text(s.as_str()),
                    Scalar::Number(n) => CellValue::Number(*n),
                    Scalar::Bool(b) => CellValue::Bool(*b),
                };
                let item = ListItem {
                    text: value.to_plain_string(),
                    value: Picked::Of(value, None),
                };
                edit.pick_entry(sheet, *row, *col, &item)?;
                let at = MergedRange::clamped(*row, *col, *row, *col);
                let invalid_values = edit.misfits(sheet, &[at]);
                if invalid_values.is_cut || !invalid_values.cells.is_empty() {
                    return Err(invalid());
                }
            }
            Self::Clear { area: [r, c, y, x] } => {
                edit.clear_range(sheet, *r, *c, *y, *x)?;
            }
            Self::Format {
                area: [r, c, y, x],
                bold,
                italic,
            } => {
                let patch = StylePatch {
                    bold: *bold,
                    italic: *italic,
                    ..Default::default()
                };
                edit.set_range_style(sheet, *r, *c, *y, *x, &patch)?;
            }
            Self::SortRows {
                first,
                last,
                key,
                descending,
            } => {
                edit.sort_rows(sheet, *first, *last, *key, *descending)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Script(Vec<SheetAction>);
impl Script {
    pub fn parse(json: &str) -> Result<Self> {
        if json.len() > MAX_BYTES {
            return Err(invalid());
        }
        let script: Self = serde_json::from_str(json).map_err(|_| invalid())?;
        script.check()?;
        Ok(script)
    }
    pub fn actions(&self) -> &[SheetAction] {
        &self.0
    }
    fn check(&self) -> Result<u64> {
        if self.0.is_empty() || self.0.len() > MAX_ACTIONS {
            return Err(invalid());
        }
        let mut work = 0;
        for action in &self.0 {
            let cost = action.work()?;
            if cost > MAX_WORK - work {
                return Err(invalid());
            }
            work += cost;
        }
        encode(self)?;
        Ok(work)
    }
    pub fn record(&mut self, action: SheetAction) -> Result<()> {
        self.0.push(action);
        if let Err(e) = self.check() {
            self.0.pop();
            return Err(e);
        }
        tracing::trace!(actions = self.0.len(), "recorded sheet action");
        Ok(())
    }
}

impl Sheet {
    pub fn scripts(&self) -> Result<BTreeMap<String, Script>> {
        let scripts: BTreeMap<String, Script> = read(self, SCRIPTS)?.unwrap_or_default();
        for script in scripts.values() {
            script.check()?;
        }
        Ok(scripts)
    }
}
impl EditSession {
    fn script_target(&self, sheet: usize) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(sheet, 0, 0)?;
        self.require_unprotected(sheet)?;
        if !self.wb.sheets[sheet].is_visible()
            || approx_workbook_bytes(&self.wb) > MAX_HISTORY_BYTES
        {
            return Err(invalid());
        }
        Ok(())
    }
    /// Save on this sheet only. Existing names require a different name.
    pub fn save_script(&mut self, sheet: usize, name: &str, script: &Script) -> Result<()> {
        self.script_target(sheet)?;
        script.check()?;
        let name = name.trim();
        let mut scripts = self.wb.sheets[sheet].scripts()?;
        if name.is_empty()
            || name.len() > 128
            || name.chars().any(char::is_control)
            || scripts.insert(name.into(), script.clone()).is_some()
        {
            return Err(invalid());
        }
        let encoded = encode(&scripts)?;
        self.push_undo_checkpoint();
        store(&mut self.wb.sheets[sheet], SCRIPTS, &encoded);
        tracing::info!(actions = script.0.len(), "saved sheet script");
        Ok(())
    }
    pub fn replay_script(&mut self, sheet: usize, script: &Script) -> Result<()> {
        self.script_target(sheet)?;
        let mut work = script.check()?;
        let result = self.as_one_step(|edit| {
            for action in &script.0 {
                // A row sort moves the entire row, including cells outside the key.
                if let SheetAction::SortRows { first, last, .. } = action {
                    let cells = &edit.wb.sheets[sheet].cells;
                    work += cells
                        .scan_range((*first, 0)..=(*last, u32::MAX))
                        .take(MAX_WORK as usize + 1)
                        .count() as u64;
                    if work > MAX_WORK {
                        return Err(invalid());
                    }
                }
                action.apply(edit, sheet)?;
            }
            Ok(())
        });
        tracing::info!(
            actions = script.0.len(),
            ok = result.is_ok(),
            "replayed sheet script"
        );
        result
    }
}
