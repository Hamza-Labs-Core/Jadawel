// SPDX-License-Identifier: MPL-2.0
//! Local web functions. No URL or XML content belongs in the trace.
use super::*;

pub(super) fn encode_url(text: &str) -> Attempt<CellValue> {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 15)]));
        }
        if encoded.len() > MAX_CELL_TEXT_CHARS {
            return Err(CellError::Value);
        }
    }
    Ok(bounded_text(encoded))
}

impl EvalCtx<'_, '_> {
    pub(in crate::formula::eval) fn filter_xml(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        args: &[Expr],
    ) -> Attempt<Grid> {
        let [xml, path] = args else {
            return Err(CellError::Value);
        };
        let xml = self.text_arg(wb, at, xml)?;
        let path = self.text_arg(wb, at, path)?;
        // Cap the document and charge for each path step before parsing. roxmltree
        // rejects DTDs by default and has no external resource resolver.
        if xml.chars().count() > MAX_CELL_TEXT_CHARS || path.len() > 4096 {
            return Err(CellError::Value);
        }
        let steps = path.matches('/').count() as u64 + 1;
        if let Some(error) = self.charge_work(steps * xml.len() as u64) {
            return Err(error);
        }
        let doc = roxmltree::Document::parse(&xml).map_err(|_| CellError::Value)?;
        let Some(values) = select(&doc, path.trim()) else {
            // Preserve a workbook's cache for XPath expressions beyond this subset.
            return self.not_described();
        };
        tracing::trace!(matches = values.len(), "FILTERXML selection");
        if values.is_empty() {
            return Err(CellError::Value);
        }
        Ok(Grid::new(values.len(), 1, values))
    }
}

/// Child steps, a leading descendant search, positions, attribute equality,
/// and terminal attributes or text nodes. Each level is in document order.
fn select(doc: &roxmltree::Document<'_>, path: &str) -> Option<Vec<CellValue>> {
    let deep = path.starts_with("//");
    let path = path
        .strip_prefix("//")
        .or_else(|| path.strip_prefix('/'))
        .unwrap_or(path);
    let mut nodes = vec![doc.root()];
    let mut parts = path.split('/').enumerate().peekable();
    while let Some((index, step)) = parts.next() {
        if step.is_empty() {
            // A descendant step inside a path needs a fuller XPath evaluator.
            if index > 0 && parts.peek().is_some() {
                return None;
            }
            return Some(Vec::new());
        }
        if parts.peek().is_none() {
            if let Some(attr) = step.strip_prefix('@') {
                if deep && index == 0 {
                    nodes = doc.descendants().filter(|n| n.is_element()).collect();
                }
                return Some(
                    nodes
                        .iter()
                        .filter_map(|n| n.attribute(attr))
                        .map(|s| bounded_text(s.to_owned()))
                        .collect(),
                );
            }
            if step == "text()" {
                if deep && index == 0 {
                    nodes = doc.descendants().filter(|n| n.is_element()).collect();
                }
                return Some(
                    nodes
                        .iter()
                        .flat_map(|n| n.children())
                        .filter(|n| n.is_text())
                        .map(|n| bounded_text(n.text().unwrap_or_default().to_owned()))
                        .collect(),
                );
            }
        }
        if step.contains('[') && !step.ends_with(']') {
            return Some(Vec::new());
        }
        let (tag, predicate) = match step.split_once('[') {
            Some((tag, rest)) => (tag, Some(rest.strip_suffix(']')?.trim())),
            None => (step, None),
        };
        if tag != "*"
            && !tag
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            return None;
        }
        let mut position = None;
        let mut attribute = None;
        if let Some(test) = predicate {
            if let Some(pair) = test.strip_prefix('@') {
                let (key, value) = pair.split_once('=')?;
                let value = value.trim();
                let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
                attribute = Some((key.trim(), value.strip_prefix(quote)?.strip_suffix(quote)?));
            } else {
                position = Some(test.parse::<usize>().ok()?);
            }
        }
        let matches = |node: &roxmltree::Node<'_, '_>| {
            node.is_element()
                && (tag == "*" || node.has_tag_name(tag))
                && attribute.is_none_or(|(key, value)| node.attribute(key) == Some(value))
        };
        let mut next = Vec::new();
        if deep && index == 0 {
            // //x[1] selects the first x of each parent.
            let mut counts = std::collections::HashMap::new();
            for node in doc.descendants().filter(matches) {
                if let Some(wanted) = position {
                    let count = counts.entry(node.parent()?.id()).or_insert(0usize);
                    *count += 1;
                    if *count != wanted {
                        continue;
                    }
                }
                next.push(node);
            }
        } else {
            for node in nodes {
                for (i, child) in node.children().filter(matches).enumerate() {
                    if position.is_none_or(|wanted| wanted == i + 1) {
                        next.push(child);
                    }
                }
            }
        }
        nodes = next;
    }
    // Nested matches can repeat the same text many times.
    let mut remaining = 4 * MAX_CELL_TEXT_CHARS;
    let mut values = Vec::new();
    for node in nodes {
        let mut text = String::new();
        for child in node.descendants() {
            remaining = remaining.checked_sub(1)?;
            if child.is_text() {
                let part = child.text().unwrap_or_default();
                remaining = remaining.checked_sub(part.len())?;
                text.push_str(part);
            }
        }
        values.push(bounded_text(text));
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoding_is_bounded_and_uses_utf8_bytes() {
        assert_eq!(encode_url("🙂").unwrap().to_plain_string(), "%F0%9F%99%82");
        assert_eq!(
            encode_url(&" ".repeat(MAX_CELL_TEXT_CHARS)),
            Err(CellError::Value)
        );
    }
}
