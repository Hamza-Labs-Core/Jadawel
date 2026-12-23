# Open and save

## Open a file

Double-click the file, or start Jadawel with the file as its argument. Jadawel reads `.xlsx`, `.ods`, `.csv` and `.tsv` files.

The file you open is never changed. Jadawel always writes a new file.

## Read only

Some files open for reading only. A line at the bottom of the grid says why:

- **Read only: this workbook is too large to edit in Jadawel.** The workbook has more cells than the editor takes, or parts of it were left out when it was loaded.
- **Read only: every sheet in this workbook is hidden.**

In a read-only workbook you can look, search and copy cells. You cannot change or save it.

## Show a hidden sheet

When a workbook has hidden sheets, the sheets pane lists **Show hidden sheets…**. Choose it, then choose a sheet name to show it. A sheet that is marked very hidden in the file stays hidden. Jadawel tells you: *Very hidden sheets can’t be shown here.*

## Save a new copy

Saving always creates a new `.xlsx` file. It never replaces the file you opened or any other file.

1. Press <kbd>Ctrl+S</kbd>, click the save button in the title bar, or choose **File** > **Save a new copy**.
2. The **Save a new copy · XLSX** dialog shows a suggested path. Keep it or type another path that ends in `.xlsx`.
3. Choose **Save**.

After the save, the status bar says **Saved on this device**. The next save suggests a new name again, with a number at the end.

Jadawel refuses to save in its own program folder. Choose a folder such as Documents.

### Notes before a save

- If the workbook holds comments, conditional formatting, hyperlinks or pictures that Jadawel cannot write, the dialog says: *The XLSX copy will omit …* followed by what is left out.
- If some formulas could not be recalculated, Jadawel asks you to continue with the saved results. Choose **Use cached results** to go on, or **Cancel**.

## Export

Export writes a file and leaves the saved state of the workbook as it was.

1. Press <kbd>Ctrl+K</kbd> and run **Export workbook or active sheet**, choose **Export** on the side rail, or choose **File** > **Export workbook or active sheet**.
2. Choose **XLSX**, **CSV** or **TSV**. The path ends in that extension.
3. Choose **Export**.

- **XLSX** writes the whole workbook.
- **CSV** and **TSV** write the active sheet only, as formatted text. A CSV file separates values with commas. A TSV file separates them with tabs.

## Close with unsaved changes

When you close the window with changes that are not saved, Jadawel asks: *Discard unsaved changes?* Choose **Discard changes** to close, or **Cancel** to go back.

## A file does not open

Jadawel shows **Error opening** followed by the file name and the reason, then closes. The file may be damaged, or it may not be a spreadsheet. Open it in the program that made it and save a copy as `.xlsx`. See [Fixing problems](11-fixing-problems.md).
