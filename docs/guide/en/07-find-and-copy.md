# Find, replace and copy

## Find in a sheet

1. Press <kbd>Ctrl+F</kbd>, or run **Find in sheet** from the command field.
2. Type what you look for. The first match is selected as you type.
3. Press <kbd>F3</kbd> or <kbd>Enter</kbd> for the next match. Hold <kbd>Shift</kbd> to go back.
4. Press <kbd>Esc</kbd> to close the search box.

The search box also has buttons for **Previous match**, **Next match**, **Replace** and **Close find**. It shows which match is selected and how many there are, such as `2 / 17`.

- The search looks in the sheet that is open. When you switch sheets, the search starts again there. Turn on **All sheets** to go on in the other sheets.
- When you change a cell, the matches are found again.
- A `+` after the count means that more matches may follow while the sheet is still being read.
- **Save**, **Bold**, **Italic** and the command field work while you type in the search box. Other keys go to the text you type.

The second row of the box has five options:

| Option | What it does |
| --- | --- |
| **Match case** | *Red* and *red* are different |
| **Whole cell** | The cell has this text and nothing else |
| **Look in formulas** | Look in what was typed, such as `=SUM(A1:A5)`, not in the result |
| **Match Arabic marks and hamza** | Off: *احمد* finds *أحمد* and *أَحْمَد*. On: only the same letters and marks |
| **All sheets** | Go on in the other sheets, and replace in all of them |

## Replace

1. Press <kbd>Ctrl+H</kbd>, or run **Find and replace** from the command field.
2. Type what you look for, then what to put in its place. Leave the second field empty to remove the text.
3. Press **Replace** to change the selected match and go to the next one, or **Replace all** to change every match.

**Replace all** is one step: one <kbd>Ctrl+Z</kbd> brings everything back.

- To change formulas, turn on **Look in formulas**. A formula that would no longer be valid stays as it was.
- The result of a formula cannot be replaced. The box says how many cells stayed as they were.
- Rows hidden by a filter and hidden sheets are not changed.
- A cell keeps its format, and a text with several fonts keeps them.

## Copy cells

1. Select the cells.
2. Press <kbd>Ctrl+C</kbd>, or run **Copy selected cells** from the command field.
3. Paste in another program.

The text has a tab between two columns and a new line between two rows.

A selection of more than 250,000 cells or 16 MiB is cut short. Jadawel says: *The selection is too large. Only … cells were copied.* The numbers are rows × columns.

If the clipboard cannot be used, Jadawel says: *Could not copy. The clipboard is not available right now.*

## Jump to a cell

- Press <kbd>Ctrl+Home</kbd> for `A1`.
- Press <kbd>Ctrl+End</kbd> for the last cell with data.
- Hold <kbd>Ctrl</kbd> and press an arrow key to jump to the edge of the filled cells.

More keys are in [Keyboard shortcuts](09-keyboard-shortcuts.md).
