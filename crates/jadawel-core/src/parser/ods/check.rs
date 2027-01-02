// SPDX-License-Identifier: MPL-2.0
//! Whether a large spreadsheet that was just saved opens again. Its rows go through the same
//! code that reads their cells, and are only counted, one after the other.
use std::collections::BTreeMap;

use super::*;
use crate::parser::pieces::Rows;

/// The first and last columns of the tables that have their names in a row.
type Headers = BTreeMap<u32, Vec<(u32, u32)>>;

/// What a spreadsheet takes when it is opened.
struct Count<'l> {
    limits: &'l SecurityLimits,
    /// The formats, names and tables. It has no cells but those that name a column of a table.
    wb: Workbook,
    style_map: HashMap<String, usize>,
    data_styles: HashMap<String, Arc<str>>,
    date_style: usize,
    /// Bytes of text.
    bytes: usize,
    cells: usize,
    styled_cells: usize,
    repeat_work: usize,
    drawing_bytes_left: u64,
}

/// Check a flat file.
pub(in crate::parser) fn check_flat(bytes: &[u8], limits: &SecurityLimits) -> Result<()> {
    let xml = flat_xml(bytes, limits)?;
    let pieces = Pieces::new("document.fods", xml, pieces::is_table_row, limits)?;
    let doc = pieces.document()?;
    check_flat_root(doc.root_element())?;
    Count::new(limits).document(doc.root_element(), &pieces)
}

/// Check a package.
pub(in crate::parser) fn check_package(zip: &mut SafeZip, limits: &SecurityLimits) -> Result<()> {
    let mut count = Count::new(limits);
    if let Some(xml) = zip.read_utf8("styles.xml")? {
        let doc = parse_xml_safe("styles.xml", &xml, limits)?;
        count.styles(doc.root_element())?;
    }
    let pieces = Pieces::from_zip(zip, "content.xml", pieces::is_table_row, limits)?
        .ok_or_else(no_content)?;
    let doc = pieces.document()?;
    // The reader does without a damaged one, but not without one that is too large.
    zip.read_utf8("settings.xml")?;
    count.document(doc.root_element(), &pieces)
}

impl<'l> Count<'l> {
    fn new(limits: &'l SecurityLimits) -> Self {
        Self {
            limits,
            wb: Workbook::new("", SourceFormat::Ods),
            style_map: HashMap::new(),
            data_styles: HashMap::new(),
            date_style: 0,
            bytes: 0,
            cells: 0,
            styled_cells: 0,
            repeat_work: 0,
            drawing_bytes_left: limits.max_drawing_bytes,
        }
    }

    fn styles(&mut self, root: Node<'_, '_>) -> Result<()> {
        collect_ods_styles(
            root,
            &mut |style| self.wb.add_style(style),
            &mut self.style_map,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut self.data_styles,
            &mut self.bytes,
            self.limits,
        )
    }

    fn document(&mut self, root: Node<'_, '_>, pieces: &Pieces<'_>) -> Result<()> {
        let limits = self.limits;
        self.styles(root)?;
        self.date_style = self.wb.add_style(date_format());
        let mut file = pieces.file();
        let mut rows = pieces.rows(&mut file)?;
        let tables: Vec<_> = root
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "table")
            .collect();
        if tables.len() > limits.max_sheets {
            return Err(too_many_sheets(limits));
        }
        if tables.is_empty() {
            return Err(no_tables());
        }
        for table in &tables {
            let name = attr_local(*table, "name").unwrap_or("Sheet");
            self.wb.sheets.push(Sheet::new(name));
        }
        let mut headers = vec![Headers::new(); tables.len()];
        for (node, sheet, range) in database_ranges(root, &self.wb, limits)? {
            if has_header(node) {
                let row = headers[sheet].entry(range.start_row).or_default();
                row.push((range.start_col, range.end_col));
            }
        }
        // Which rows a filter hides.
        let mut filtered = Vec::new();
        for (sheet, (table, headers)) in tables.into_iter().zip(&headers).enumerate() {
            filtered.push(self.table(table, sheet, headers, pieces, &mut rows)?);
        }
        read_names(root, &mut self.wb, &mut self.bytes, limits)?;
        parse_ods_database_ranges(root, &mut self.wb, &mut self.bytes, limits)?;
        // The reader keeps such rows one by one, if it knows the filter.
        for (sheet, filtered) in self.wb.sheets.iter().zip(&filtered) {
            for (first, last) in runs_in(filtered, filter_ranges(sheet)) {
                let rows = (last - first + 1) as usize;
                account_bytes(&mut self.bytes, rows * FILTERED_ROW_BYTES, limits)?;
            }
        }
        debug!(
            sheets = self.wb.sheets.len(),
            cells = self.cells,
            styled = self.styled_cells,
            work = self.repeat_work,
            text = self.bytes,
            "counted the cells of a saved open document"
        );
        Ok(())
    }

    /// Count the rows of a sheet, in the same places as the reader. This gives the runs of
    /// those that a filter hides.
    fn table(
        &mut self,
        table: Node<'_, '_>,
        sheet: usize,
        headers: &Headers,
        pieces: &Pieces<'_>,
        rows: &mut Rows<'_>,
    ) -> Result<Vec<(u32, u32)>> {
        let mut filtered = Vec::new();
        let mut row_cursor: u32 = 0;
        let mut stack = vec![table.children()];
        while let Some(nodes) = stack.last_mut() {
            let Some(child) = nodes.next() else {
                stack.pop();
                continue;
            };
            match child.tag_name().name() {
                "table-header-rows" | "table-rows" | "table-row-group" => {
                    stack.push(child.children());
                    continue;
                }
                "shapes" => {
                    for node in child.children().filter(|n| n.has_tag_name("frame")) {
                        let frame = read_frame(node, &mut self.drawing_bytes_left);
                        let xml = frame.and_then(|(frame, _)| frame.xml);
                        self.add_text(xml.map_or(0, |xml| xml.len()))?;
                    }
                    continue;
                }
                "table-row" => {}
                _ if pieces.is_run(child) => {}
                _ => continue,
            }
            let is_grouped = child
                .ancestors()
                .take_while(|n| *n != table)
                .any(|n| n.tag_name().name() == "table-row-group");
            let outline = Outline {
                level: u8::from(is_grouped),
                hidden: false,
            };
            rows.visit(child, &mut |row, _| {
                let start = row_cursor;
                self.row(row, sheet, headers, &mut row_cursor, &mut filtered)?;
                let end = row_cursor.min(MAX_EXCEL_ROWS);
                outline.lines(start, end).map(drop)
            })?;
        }
        Ok(filtered)
    }

    fn row(
        &mut self,
        node: Node<'_, '_>,
        sheet: usize,
        headers: &Headers,
        row_cursor: &mut u32,
        filtered: &mut Vec<(u32, u32)>,
    ) -> Result<()> {
        let limits = self.limits;
        let repeat = attr_local(node, "number-rows-repeated")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        if repeat == 0 {
            return Ok(());
        }
        let start = *row_cursor;
        *row_cursor = start.saturating_add(repeat);
        let last = start.saturating_add(repeat - 1).min(limits.max_row_index);
        // None if the sheet has no more rows.
        let room = last.saturating_add(1).saturating_sub(start);
        if attr_local(node, "visibility") == Some("filter") && room > 0 {
            match filtered.last_mut() {
                Some((_, end)) if *end + 1 == start => *end = last,
                _ => filtered.push((start, last)),
            }
        }
        // No formula gets its cells back here, so nothing has to say how a value is written.
        // What the reader takes down for that is no text that it counts and this does not.
        let cells = read_ods_cells(
            node,
            false,
            &self.style_map,
            self.date_style,
            self.wb.date_1904,
            &mut self.bytes,
            &mut self.drawing_bytes_left,
            limits,
        )?;
        let rows = match (cells.has_content, cells.has_styled) {
            (true, _) => repeat,
            (false, true) => styled_rows_that_fit(
                &cells.items,
                cells.nodes,
                self.styled_cells,
                self.repeat_work,
                limits,
            )
            .min(repeat),
            (false, false) => return Ok(()),
        };
        account_work(&mut self.repeat_work, rows, cells.nodes, limits)?;
        let rows = rows.min(room);
        let named: Vec<_> = headers.range(start..start.saturating_add(rows)).collect();
        let rows = rows as usize;

        let mut col: u32 = 0;
        // How many there are in one of the rows.
        let (mut filled, mut styled) = (0usize, 0usize);
        for item in &cells.items {
            let (ParsedOdsCellItem::Covered { repeat } | ParsedOdsCellItem::Cell { repeat, .. }) =
                item;
            let room = limits.max_col_index.saturating_add(1).saturating_sub(col);
            let cols = (*repeat).min(room);
            let first = col;
            col = col.saturating_add(*repeat);
            let ParsedOdsCellItem::Cell {
                style_id,
                value,
                formula,
                hyperlink,
                note,
                frames,
                ..
            } = item
            else {
                continue;
            };
            for frame in frames {
                self.add_text(frame.size().saturating_mul(rows))?;
            }
            let is_filled =
                !value.is_empty() || formula.is_some() || hyperlink.is_some() || note.is_some();
            if is_filled {
                filled = filled.saturating_add(cols as usize);
                // Before any of them is kept as the name of a column.
                let cells = self.cells.saturating_add(filled.saturating_mul(rows));
                if cells > limits.max_materialized_cells {
                    return Err(too_many_cells(limits));
                }
                for &(&row, tables) in &named {
                    for &(from, to) in tables {
                        for col in from.max(first)..to.saturating_add(1).min(first + cols) {
                            let cell = Cell {
                                value: value.clone(),
                                style_id: *style_id,
                                ..Default::default()
                            };
                            self.wb.sheets[sheet].set_cell(row, col, cell);
                        }
                    }
                }
            } else if *style_id != 0 {
                styled += cols.min(STYLED_CELL_REPEAT_CAP) as usize;
            }
        }
        self.cells = self.cells.saturating_add(filled.saturating_mul(rows));
        // Formats that there is no room for are left out.
        let styled = self
            .styled_cells
            .saturating_add(styled.saturating_mul(rows));
        self.styled_cells = styled.min(styled_cell_budget(limits));
        Ok(())
    }

    fn add_text(&mut self, bytes: usize) -> Result<()> {
        account_bytes(&mut self.bytes, bytes, self.limits)
    }
}
