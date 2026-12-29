// SPDX-License-Identifier: MPL-2.0
//! Persisted default save format preference for new workbooks (`.xlsx` vs `.ods`).
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "default-save-format.txt";
const MAX_PREF_BYTES: u64 = 64;

/// Default format suggested when saving a new workbook.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DefaultSaveFormat {
    #[default]
    Xlsx,
    Ods,
}

impl DefaultSaveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
        }
    }

    pub fn is_ods(self) -> bool {
        matches!(self, Self::Ods)
    }
}

thread_local! {
    static STORE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static MEM: Cell<DefaultSaveFormat> = const { Cell::new(DefaultSaveFormat::Xlsx) };
}

/// Load the saved default format from `dir`, falling back to `.xlsx`.
pub fn load_at(dir: &Path) -> DefaultSaveFormat {
    let path = dir.join(FILE_NAME);
    let Ok(meta) = std::fs::metadata(&path) else {
        return DefaultSaveFormat::Xlsx;
    };
    if !meta.is_file() || meta.len() > MAX_PREF_BYTES {
        return DefaultSaveFormat::Xlsx;
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return DefaultSaveFormat::Xlsx;
    };
    if text.trim().eq_ignore_ascii_case("ods") {
        DefaultSaveFormat::Ods
    } else {
        DefaultSaveFormat::Xlsx
    }
}

/// Persist the default save format into `dir`.
pub fn save_at(dir: &Path, fmt: DefaultSaveFormat) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let path = dir.join(FILE_NAME);
    jadawel_core::write::write_bytes_atomic(fmt.extension().as_bytes(), &path, None, true).is_ok()
}

/// Configure where the current thread stores the default save format preference.
/// `None` keeps changes in memory only (default for isolated tests).
pub fn use_store_in(dir: Option<PathBuf>) {
    let loaded = match dir.as_deref() {
        Some(dir) => load_at(dir),
        None => DefaultSaveFormat::Xlsx,
    };
    MEM.set(loaded);
    STORE.set(dir);
}

/// Use Jadawel's standard per-user data directory for the preference.
pub fn use_default_store() {
    use_store_in(crate::data::data_folder());
}

/// Return the currently active default save format.
pub fn current() -> DefaultSaveFormat {
    STORE.with_borrow(|dir| match dir.as_deref() {
        Some(dir) => load_at(dir),
        None => MEM.get(),
    })
}

/// Update the default save format (and persist it when a store folder is configured).
pub fn set(fmt: DefaultSaveFormat) {
    MEM.set(fmt);
    let persisted = STORE.with_borrow(|dir| dir.as_deref().map(|d| save_at(d, fmt)));
    tracing::info!(
        default_format = fmt.extension(),
        persisted = persisted.unwrap_or(false),
        "updated default save format preference"
    );
}
