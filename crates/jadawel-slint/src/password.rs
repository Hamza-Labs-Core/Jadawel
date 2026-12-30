// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{JadawelError, Result};
use slint::ComponentHandle;
use zeroize::Zeroizing;

pub(crate) struct Password(Zeroizing<String>);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password([redacted])")
    }
}

#[derive(Debug)]
enum Failure {
    Wrong,
    Invalid,
}

impl Password {
    pub(crate) fn new(value: &str) -> Self {
        Self(Zeroizing::new(value.to_owned()))
    }

    fn open(&self, data: &[u8]) -> std::result::Result<Zeroizing<Vec<u8>>, Failure> {
        let result = msoffice_crypto::decrypt_ooxml(data, &self.0);
        tracing::info!(success = result.is_ok(), "opening encrypted workbook");
        result.map(Zeroizing::new).map_err(|e| match e {
            msoffice_crypto::Error::WrongPassword => Failure::Wrong,
            _ => Failure::Invalid,
        })
    }

    pub(crate) fn seal(&self, data: Vec<u8>) -> Result<Vec<u8>> {
        let result = msoffice_crypto::encrypt_ooxml(&Zeroizing::new(data), &self.0);
        tracing::info!(success = result.is_ok(), "encrypting workbook");
        result.map_err(|_| JadawelError::MalformedContent("encryption failed".into()))
    }

    pub(crate) fn verify(&self, data: &[u8], sheets: usize) -> bool {
        self.open(data).is_ok_and(|plain| readable(&plain, sheets))
    }
}

pub(crate) fn readable(data: &[u8], sheets: usize) -> bool {
    readable_as(data, sheets, "book.xlsx", false)
}

pub(crate) fn readable_as(data: &[u8], sheets: usize, hint: &str, single_sheet: bool) -> bool {
    if single_sheet && data.is_empty() {
        return true;
    }
    let limits = jadawel_core::SecurityLimits::desktop();
    jadawel_core::edit::EditSession::open(data, Some(hint), &limits).is_ok_and(|saved| {
        if single_sheet {
            !saved.workbook().sheets.is_empty()
        } else {
            saved.workbook().sheets.len() == sheets
        }
    })
}

/// Plain BIFF workbooks share the compound-file signature with protected OOXML.
pub(crate) fn needs_password(data: &[u8]) -> bool {
    msoffice_crypto::classify(data).document == msoffice_crypto::Document::OoxmlPackage
}

type Unlocked = (Password, Zeroizing<Vec<u8>>);

/// Only used before the main window starts. The editor retains the ciphertext
/// for conflict checks and keeps the password outside the serializable model.
pub(crate) fn prompt(data: &[u8], rtl: bool) -> Result<Option<Unlocked>> {
    use std::{cell::RefCell, rc::Rc};
    let dialog = crate::Unlock::new().map_err(|_| JadawelError::UnsupportedFormat)?;
    dialog.set_ar(rtl);
    let answer = Rc::new(RefCell::new(None));
    let slot = answer.clone();
    let weak = dialog.as_weak();
    dialog.on_answer(move |value| {
        if !value.is_empty() {
            *slot.borrow_mut() = Some(Password::new(value.as_str()));
        }
        if let Some(win) = weak.upgrade() {
            let _ = win.hide();
        }
    });
    loop {
        dialog.run().map_err(|_| JadawelError::UnsupportedFormat)?;
        let Some(password) = answer.borrow_mut().take() else {
            return Ok(None);
        };
        match password.open(data) {
            Ok(plain) => return Ok(Some((password, plain))),
            Err(Failure::Wrong) => dialog.set_wrong(true),
            Err(Failure::Invalid) => return Err(JadawelError::UnsupportedFormat),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jadawel_core::{edit::EditSession, write_xlsx};

    #[test]
    fn plain_binary_excel_does_not_need_the_ooxml_password_dialog() {
        let xls = include_bytes!("../../jadawel-core/tests/fixtures/data.xls");
        assert!(msoffice_crypto::is_cfb_office(xls));
        assert!(!needs_password(xls));
    }

    #[test]
    fn opens_standard_and_agile_and_saves_agile() {
        #[derive(Clone, Default)]
        struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer({
                let log = log.clone();
                move || log.clone()
            })
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let book = EditSession::new_blank(false);
        let plain = write_xlsx(book.workbook()).unwrap();
        let password = Password::new("salary-canary-123");
        for bits in [128, 192, 256] {
            let file =
                msoffice_crypto::encrypt_ooxml_standard_with_key_bits(&plain, &password.0, bits)
                    .unwrap();
            assert!(needs_password(&file));
            assert_eq!(*password.open(&file).unwrap(), plain);
        }
        let file = password.seal(plain.clone()).unwrap();
        assert!(needs_password(&file));
        assert_eq!(*password.open(&file).unwrap(), plain);
        let wrong = Password::new("wrong-canary");
        let error = wrong.open(&file).unwrap_err();
        assert!(matches!(error, Failure::Wrong));
        let diagnostic = format!("{password:?} {wrong:?} {error:?}");
        assert!(!diagnostic.contains("canary"));
        let captured = log.0.lock().unwrap();
        let text = String::from_utf8_lossy(&captured);
        assert!(text.contains("opening encrypted workbook"));
        assert!(!text.contains("canary"));
        assert!(!file.windows(6).any(|w| w == b"canary"));
    }
}
