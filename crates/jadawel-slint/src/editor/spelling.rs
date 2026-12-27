// SPDX-License-Identifier: MPL-2.0
//! Offline spelling review. The user's words and the lock are shared with Nosos.
use super::*;
use jadawel_core::edit::TextPlace;
use nosos_spell::{letters, words, Language, Tags};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

fn plain(word: &str) -> String {
    letters(word)
        .chars()
        .filter(|c| !matches!(c, '\u{64b}'..='\u{652}' | '\u{670}' | '\u{640}'))
        .map(|c| if c == '\u{2019}' { '\'' } else { c })
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
mod dictionary {
    use super::HashSet;
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    pub(super) fn folder() -> Option<PathBuf> {
        let var = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let base = if cfg!(windows) {
            var("LOCALAPPDATA")?
        } else if cfg!(target_os = "macos") {
            var("HOME")?.join("Library/Application Support")
        } else {
            var("XDG_STATE_HOME").or_else(|| Some(var("HOME")?.join(".local/state")))?
        };
        Some(base.join("Nosos"))
    }

    pub(super) fn read(dir: &Path) -> io::Result<HashSet<String>> {
        let path = dir.join("words.txt");
        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
            Err(e) => return Err(e),
            Ok(m) if m.len() > 4 * 1024 * 1024 => return Err(io::Error::other("Dictionary full")),
            _ => {}
        }
        Ok(fs::read_to_string(path)?
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(50_000)
            .map(str::to_owned)
            .collect())
    }

    pub(super) fn add(dir: &Path, word: &str) -> io::Result<()> {
        use io::Write;
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join("words.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let own = read(dir)?;
        if own.contains(word) {
            return Ok(());
        }
        let path = dir.join("words.txt");
        let old = fs::read_to_string(&path).or_else(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Ok(String::new())
            } else {
                Err(e)
            }
        })?;
        let separator = if old.is_empty() || old.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let line = format!("{separator}{word}\n");
        if own.len() >= 50_000 || old.len() + line.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other("Dictionary full"));
        }
        fs::File::options()
            .append(true)
            .create(true)
            .open(path)?
            .write_all(line.as_bytes())
    }

    #[test]
    fn shares_nosos_words_without_overwriting_another_window() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("words.txt"), "\u{feff}Jadawel\r\nمكتب").unwrap();
        add(dir, "Nosos").unwrap();
        add(dir, "Nosos").unwrap();
        assert_eq!(
            read(dir).unwrap(),
            HashSet::from(["Jadawel", "مكتب", "Nosos"].map(String::from))
        );
        assert_eq!(
            fs::read_to_string(dir.join("words.txt"))
                .unwrap()
                .matches("Nosos")
                .count(),
            1
        );
    }
}

#[derive(Default)]
struct Review {
    texts: Vec<(TextPlace, String)>,
    index: usize,
    range: Range<usize>,
    own: HashSet<String>,
    ignored: HashSet<String>,
    revision: u64,
    sheet: usize,
}

impl Review {
    fn next(&mut self) -> Option<(String, String)> {
        while let Some((_, text)) = self.texts.get(self.index) {
            let start = self.range.end;
            for word in words(&text[start..]) {
                let key = plain(word.text);
                if self.ignored.contains(&key)
                    || self.own.contains(&key)
                    || self.own.contains(&key.to_lowercase())
                {
                    continue;
                }
                let Some(lang) = Language::of(&key, Tags::default()) else {
                    continue;
                };
                if lang.knows(&key) {
                    continue;
                }
                self.range = start + word.range.start..start + word.range.end;
                let suggestion = lang
                    .suggest(&key, 1)
                    .pop()
                    .unwrap_or_else(|| word.text.to_owned());
                return Some((word.text.to_owned(), suggestion));
            }
            self.index += 1;
            self.range = 0..0;
        }
        None
    }

    fn change(&mut self, editor: &mut Editor, with: &str, all: bool) -> Result<()> {
        let old = &self.texts[self.index].1[self.range.clone()];
        let mut edits = BTreeMap::new();
        let mut cursor = self.range.end;
        for (i, (place, text)) in self.texts.iter().enumerate() {
            let ranges = if all {
                words(text)
                    .filter(|w| w.text == old)
                    .map(|w| w.range)
                    .collect::<Vec<_>>()
            } else if i == self.index {
                vec![self.range.clone()]
            } else {
                continue;
            };
            if i == self.index {
                for r in ranges.iter().filter(|r| r.end <= self.range.end) {
                    cursor = cursor - r.len() + with.len()
                }
            }
            if !ranges.is_empty() {
                edits.insert(*place, ranges);
            }
        }
        editor.session.correct_spelling(self.sheet, edits, with)?;
        self.revision = editor.session.revision();
        self.texts = editor.session.spelling_text(self.sheet);
        self.range = 0..cursor;
        if let Some((_, text)) = self.texts.get(self.index) {
            if !text.is_char_boundary(cursor) {
                self.range = 0..0
            }
        }
        editor.lay_out();
        Ok(())
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    let state = RefCell::new(Review::default());
    win.on_spell(move |action| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let ar = w.get_ui_rtl();
        let mut editor = model.borrow_mut();
        let mut review = state.borrow_mut();
        if action == "start" {
            *review = Review {
                sheet: editor.sheet,
                revision: editor.session.revision(),
                texts: editor.session.spelling_text(editor.sheet),
                ..Review::default()
            };
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(dir) = dictionary::folder() {
                review.own = dictionary::read(&dir).unwrap_or_default()
            }
        } else if action == "cancel"
            || review.sheet != editor.sheet
            || review.revision != editor.session.revision()
            || review.index >= review.texts.len()
        {
            *review = Review::default();
            return false;
        } else {
            let key = plain(&review.texts[review.index].1[review.range.clone()]);
            match action.as_str() {
                "add" => {
                    #[cfg(not(target_arch = "wasm32"))]
                    let saved =
                        dictionary::folder().is_some_and(|dir| dictionary::add(&dir, &key).is_ok());
                    #[cfg(target_arch = "wasm32")]
                    let saved = false;
                    if !saved {
                        w.set_spell_status(
                            if ar {
                                "تعذّر حفظ الكلمة في القاموس."
                            } else {
                                "Could not save the word to the dictionary."
                            }
                            .into(),
                        );
                        return true;
                    }
                    review.own.insert(key);
                }
                "ignore-all" => {
                    review.ignored.insert(key);
                }
                "change" | "change-all" => {
                    let replacement = w.get_spell_replacement();
                    if replacement.trim().is_empty() {
                        w.set_spell_status(
                            if ar {
                                "اكتب البديل."
                            } else {
                                "Enter a replacement."
                            }
                            .into(),
                        );
                        return true;
                    }
                    let result = review.change(&mut editor, &replacement, action == "change-all");
                    if !editor.finish(&w, result) {
                        w.set_spell_status(w.get_message());
                        return true;
                    }
                }
                _ => {}
            }
        }
        w.set_spell_status("".into());
        if let Some((word, suggestion)) = review.next() {
            let (place, text) = &review.texts[review.index];
            let label = match *place {
                TextPlace::Cell(r, c) => format_cell_ref(r, c),
                TextPlace::Comment(r, c, _) => format!(
                    "{} {}",
                    if ar { "تعليق" } else { "Comment" },
                    format_cell_ref(r, c)
                ),
                TextPlace::Chart(n, _) => {
                    format!("{} {}", if ar { "مخطط" } else { "Chart" }, n + 1)
                }
            };
            let offset = text[..review.range.start].chars().count() + 1;
            w.set_spell_prompt(
                format!("\u{2068}{label}\u{2069} · {offset} · \u{2068}{word}\u{2069}").into(),
            );
            let before = text[..review.range.start]
                .chars()
                .rev()
                .take(24)
                .collect::<Vec<_>>();
            let after = text[review.range.end..]
                .chars()
                .take(24)
                .collect::<String>();
            w.set_spell_context(
                format!(
                    "{}{word}{after}",
                    before.into_iter().rev().collect::<String>()
                )
                .into(),
            );
            w.set_spell_replacement(suggestion.into());
            true
        } else {
            *review = Review::default();
            w.set_notice(
                if ar {
                    "اكتمل التدقيق الإملائي."
                } else {
                    "Spelling check complete."
                }
                .into(),
            );
            false
        }
    });
}
