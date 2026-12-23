# Enter and edit data

## Type in a cell

1. Click a cell.
2. Start typing. The text appears in the cell.
3. Press <kbd>Enter</kbd>.

Pressing <kbd>Enter</kbd> moves down one row. Pressing <kbd>Tab</kbd> moves to the next column. Hold <kbd>Shift</kbd> to go the other way.

To leave a cell without keeping what you typed, press <kbd>Esc</kbd>. <kbd>Ctrl+Z</kbd> does the same: it drops everything you typed since you opened the cell.

## Edit a cell

- Double-click the cell, or select it and press <kbd>F2</kbd>. Change the text, then press <kbd>Enter</kbd>.
- Click in the formula bar. Change the text, then press <kbd>Enter</kbd>.
- Click another cell. What you typed is kept.

## What the text becomes

- A number such as `42` or `3.5` becomes a number.
- `TRUE` or `FALSE` becomes a true or false value.
- Text that starts with `=` becomes a formula, for example `=A1*3`.
- A formula can use whole columns and rows: `=SUM(A:A)` adds up column A, and `=SUM(4:4)` row 4. Only the cells that are filled are read.
- Whole columns also work with a condition: `=SUM((A:A="Fig")*B:B)` adds up column B where column A says Fig. Outside a function they mean one cell: `=A:A*2` doubles the cell of column A in the same row.
- Text that starts with `'` stays text, for example `'00123`. The apostrophe is not shown in the cell.
- In a cell with the **Text** number format, everything you type stays text, formulas too. A formula that is already there can still be edited.
- A number with a leading zero, such as `00123`, stays text.
- Anything else stays text.

## Formulas that fill more than one cell

Some formulas give a list or a small table. Type the formula in one cell and Jadawel fills the cells beside and below it.

- `=FILTER(A2:C20,B2:B20>10)`: the rows where column B is more than 10.
- `=SORT(A2:C20,2,-1)`: the rows, sorted by the second column, largest first.
- `=SORTBY(A2:A20,B2:B20)`: the names in column A, in the order of column B.
- `=UNIQUE(A2:A20)`: every value once.
- `=SEQUENCE(12)`: the numbers 1 to 12.
- `=XLOOKUP("Fig",A2:A20,B2:C20)`: both cells of the row that has Fig in column A.
- `=LET(x,SUM(B2:B20),x+x*15%)`: a total with 15% on top. `x` is a name you choose.

How the result behaves:

- When the source changes, the result grows or shrinks with it.
- `C1#` means the whole result of the formula in C1, for example `=SUM(C1#)`.
- Select any cell of the result to see a frame around all of it. The status bar names the cell with the formula.
- To change or delete the result, change or delete the formula in its first cell.
- If something is in the way, the formula shows `#SPILL!` and nothing is overwritten. Clear the cells or move the formula, and the result appears. Merged cells and tables are in the way too.
- `FILTER` shows `#CALC!` when no row fits. Add a text for that case: `=FILTER(A2:A20,B2:B20>10,"none")`.

Excel 2021 and later, and Excel for Microsoft 365, open these formulas the same way.

## Select cells

- Drag across cells.
- Hold <kbd>Shift</kbd> and press an arrow key.
- Hold <kbd>Shift</kbd> and click a cell.

On a right-to-left sheet, the left and right arrow keys follow the columns as they are shown on screen.

## Clear cells

Select the cells and press <kbd>Delete</kbd> or <kbd>Backspace</kbd>. You can also choose **Clear contents** in the **Structure** tab of the sheets pane. The values and formulas go. The formatting stays.

## Undo and redo

- Press <kbd>Ctrl+Z</kbd> to undo.
- Press <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo.

Jadawel keeps up to 128 steps or 16 MiB of history, whichever comes first. When the history is full, a line at the bottom of the grid says: *Undo unavailable · History is limited to 128 steps or 16 MiB, whichever comes first.*

## Copy, cut, paste and fill

- <kbd>Ctrl+C</kbd> copies the selected cells, <kbd>Ctrl+X</kbd> cuts them and <kbd>Ctrl+V</kbd> pastes them.
- <kbd>Ctrl+D</kbd> fills the selection down from its first row.

See [Find, replace, copy and paste](07-find-and-copy.md).

## A cell cannot be changed

- A read-only workbook shows a line that says why. See [Open and save](02-open-and-save.md).
- A cell can hold up to 32,767 characters.
- You cannot change one cell of an array formula. Select the whole array.
- When a change cannot be made, Jadawel shows a line at the bottom of the grid and changes nothing.
