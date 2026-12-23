// SPDX-License-Identifier: MPL-2.0
//! The kinds of Excel files that a workbook can be saved as.
use std::path::Path;

/// A kind of Excel file. They differ in their type and in whether they may have macros.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExcelKind {
    #[default]
    Xlsx,
    /// A workbook with macros.
    Xlsm,
    /// A template.
    Xltx,
    /// A template with macros.
    Xltm,
}

impl ExcelKind {
    pub const ALL: [Self; 4] = [Self::Xlsx, Self::Xlsm, Self::Xltx, Self::Xltm];

    /// The kind that belongs to the extension of a file name.
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        Self::ALL
            .into_iter()
            .find(|kind| kind.extension().eq_ignore_ascii_case(extension))
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Xlsm => "xlsm",
            Self::Xltx => "xltx",
            Self::Xltm => "xltm",
        }
    }

    pub fn has_macros(self) -> bool {
        matches!(self, Self::Xlsm | Self::Xltm)
    }

    /// The type of the workbook part. Excel does not open a file whose name says another.
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"
            }
            Self::Xlsm => "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
            Self::Xltx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml"
            }
            Self::Xltm => "application/vnd.ms-excel.template.macroEnabled.main+xml",
        }
    }
}
