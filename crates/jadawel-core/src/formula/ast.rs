use std::collections::{HashMap, HashSet, VecDeque};

use crate::model::{CellError, Workbook};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Pos,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Text(String),
    Bool(bool),
    Error(CellError),
    CellRef {
        sheet: Option<String>,
        row: u32,
        col: u32,
    },
    RangeRef {
        sheet: Option<String>,
        start_row: u32,
        start_col: u32,
        end_row: u32,
        end_col: u32,
    },
    Name(String),
    ExternalInert(String),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
}

/// Unique coordinates of a cell inside a [`Workbook`]: `(sheet_index, row, col)`.
pub type CellCoord = (usize, u32, u32);

/// Dependency graph built from parsed formula ASTs for topological evaluation
/// and circular-reference detection.
#[derive(Debug, Default)]
pub struct DependencyGraph {
    /// `deps[cell]` = set of cells that `cell` reads from.
    pub deps: HashMap<CellCoord, Vec<CellCoord>>,
    /// `dependents[target]` = cells that depend on `target`.
    pub dependents: HashMap<CellCoord, Vec<CellCoord>>,
}

impl DependencyGraph {
    /// Builds a dependency graph across all formula cells in `wb`, referencing
    /// only populated/formula cells for ranges so huge sparse ranges stay fast.
    pub fn build(wb: &Workbook, parsed: &HashMap<CellCoord, Expr>) -> Self {
        let mut graph = Self::default();

        for (&coord, expr) in parsed {
            let mut cell_deps = Vec::new();
            collect_expr_deps(wb, coord.0, expr, &mut cell_deps);
            cell_deps.sort_unstable();
            cell_deps.dedup();
            for &dep in &cell_deps {
                graph.dependents.entry(dep).or_default().push(coord);
            }
            graph.deps.insert(coord, cell_deps);
        }

        graph
    }

    /// Computes topological evaluation order for `nodes`. Returns
    /// `(ordered_cells, circular_cells)`.
    pub fn topo_sort(&self, nodes: &[CellCoord]) -> (Vec<CellCoord>, HashSet<CellCoord>) {
        let node_set: HashSet<CellCoord> = nodes.iter().copied().collect();
        let mut in_degree: HashMap<CellCoord, usize> = HashMap::with_capacity(nodes.len());

        for &n in nodes {
            let deg = self
                .deps
                .get(&n)
                .map(|list| list.iter().filter(|d| node_set.contains(d)).count())
                .unwrap_or(0);
            in_degree.insert(n, deg);
        }

        let mut queue: VecDeque<CellCoord> = in_degree
            .iter()
            .filter_map(|(&k, &d)| if d == 0 { Some(k) } else { None })
            .collect();

        let mut order = Vec::with_capacity(nodes.len());
        while let Some(u) = queue.pop_front() {
            order.push(u);
            if let Some(readers) = self.dependents.get(&u) {
                for &v in readers {
                    if let Some(d) = in_degree.get_mut(&v) {
                        if *d > 0 {
                            *d -= 1;
                            if *d == 0 {
                                queue.push_back(v);
                            }
                        }
                    }
                }
            }
        }

        let ordered_set: HashSet<CellCoord> = order.iter().copied().collect();
        let circular: HashSet<CellCoord> = nodes
            .iter()
            .copied()
            .filter(|n| !ordered_set.contains(n))
            .collect();

        (order, circular)
    }
}

fn collect_expr_deps(
    wb: &Workbook,
    current_sheet: usize,
    expr: &Expr,
    out: &mut Vec<CellCoord>,
) {
    match expr {
        Expr::CellRef { sheet, row, col } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return,
                },
                None => current_sheet,
            };
            out.push((s_idx, *row, *col));
        }
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let s_idx = match sheet {
                Some(name) => match wb.sheet_index_by_name(name) {
                    Some(idx) => idx,
                    None => return,
                },
                None => current_sheet,
            };
            if let Some(s) = wb.sheets.get(s_idx) {
                // Only inspect populated cells inside the sparse BTreeMap!
                for (&(r, c), _) in s.cells.range((*start_row, 0)..=(*end_row, u32::MAX)) {
                    if c >= *start_col && c <= *end_col {
                        out.push((s_idx, r, c));
                    }
                }
            }
        }
        Expr::Unary { expr, .. } => collect_expr_deps(wb, current_sheet, expr, out),
        Expr::Binary { left, right, .. } => {
            collect_expr_deps(wb, current_sheet, left, out);
            collect_expr_deps(wb, current_sheet, right, out);
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_expr_deps(wb, current_sheet, a, out);
            }
        }
        _ => {}
    }
}
