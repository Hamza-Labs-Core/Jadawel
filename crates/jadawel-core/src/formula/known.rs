// SPDX-License-Identifier: MPL-2.0
//! The formulas of a workbook that were read already.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::Expr;

/// How many formulas are kept, and how many bytes their texts may have, in each half.
const MOST: usize = 100_000;
const MOST_BYTES: usize = 8 * 1024 * 1024;

/// All copies of a workbook share these, because what a formula says does not depend on the
/// cells. Of two copies nobody can tell which one has read more.
#[derive(Clone, Default)]
pub(crate) struct KnownFormulas(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    /// What was used lately. When this is full, it takes the place of the older ones, so
    /// those that nobody uses any more go.
    new: HashMap<Box<str>, Read>,
    bytes: usize,
    old: HashMap<Box<str>, Read>,
    parsed: u64,
}

struct Read {
    expr: Expr,
    /// The limit that it was read with. A higher one gives the same.
    depth: usize,
}

impl std::fmt::Debug for KnownFormulas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let known = self.lock();
        f.debug_struct("KnownFormulas")
            .field("known", &(known.new.len() + known.old.len()))
            .field("parsed", &known.parsed)
            .finish()
    }
}

impl KnownFormulas {
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many formulas had to be read, because they were not known.
    pub(crate) fn parsed(&self) -> u64 {
        self.lock().parsed
    }

    pub(crate) fn parse(&self, formula: &str, max_depth: usize) -> crate::error::Result<Expr> {
        if let Some(expr) = self.lock().get(formula, max_depth) {
            return Ok(expr);
        }
        // This takes longer, so nobody has to wait for it.
        let read = super::parse_formula(formula, max_depth);
        let mut known = self.lock();
        known.parsed += 1;
        let expr = read?;
        let read = Read {
            expr: expr.clone(),
            depth: max_depth,
        };
        known.keep(formula.into(), read);
        Ok(expr)
    }
}

impl Known {
    fn get(&mut self, formula: &str, max_depth: usize) -> Option<Expr> {
        let fits = |read: &&Read| read.depth <= max_depth;
        if let Some(read) = self.new.get(formula).filter(fits) {
            return Some(read.expr.clone());
        }
        self.old.get(formula).filter(fits)?;
        let (text, read) = self.old.remove_entry(formula)?;
        let expr = read.expr.clone();
        self.keep(text, read);
        Some(expr)
    }

    fn keep(&mut self, formula: Box<str>, read: Read) {
        if self.new.len() >= MOST || self.bytes >= MOST_BYTES {
            tracing::debug!(
                formulas = self.new.len(),
                bytes = self.bytes,
                "the older formulas that were read are dropped"
            );
            self.old = std::mem::take(&mut self.new);
            self.bytes = 0;
        }
        self.bytes += formula.len();
        self.new.insert(formula, read);
    }
}
