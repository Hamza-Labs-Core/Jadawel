# Sheets, rows and columns

## Sheets

Open the sheets pane with **Sheets** on the side rail. The pane has two tabs: **Sheets** and **Structure**.

### Switch sheets

Choose a sheet in the list. Or press <kbd>Ctrl+PageUp</kbd> for the sheet before, and <kbd>Ctrl+PageDown</kbd> for the sheet after.

### Add a sheet

Choose **+ Add sheet** at the bottom of the pane. The new sheet gets the next free name, and it opens.

### Rename a sheet

1. Choose **Rename sheet** at the bottom of the sheets pane.
2. Type the new name.
3. Choose **Apply**.

A sheet name has 1 to 31 characters. It must differ from the other names, and it cannot start or end with an apostrophe or contain `\ / ? * [ ] :`.

### Delete a sheet

1. Choose **Delete sheet**.
2. The **Delete sheet?** dialog shows the name. Choose **Delete sheet** to confirm, or **Cancel**.

One sheet must stay visible. Jadawel does not delete the last visible sheet.

### Sheet direction

- Choose the sheet direction button on the toolbar. Its name shows the current direction: **Sheet direction: left to right** or **Sheet direction: right to left**.
- In the inspector, under **Sheet**, choose **Sheet left to right** or **Sheet right to left**.

The direction changes the sheet only. The language of the window does not change. See [Appearance and language](08-settings-and-themes.md).

## Rows and columns

Open the **Structure** tab in the sheets pane. The same commands are on the toolbar.

- **Insert row** adds one row above the active cell.
- **Delete row** removes the row of the active cell.
- **Insert column** adds one column before the active cell.
- **Delete column** removes the column of the active cell.
- **Clear contents** empties the selected cells and keeps their formatting.

Formulas follow the cells they point at when rows or columns move. A formula that pointed at a deleted cell shows `#REF!`.

## Merge cells

1. Select two cells or more.
2. Choose **Merge cells** on the toolbar or in **Structure**.
3. To take the merge away, select the merged cell and choose **Unmerge**.

The button on the toolbar shows **Merge cells** or **Unmerge**, depending on the selected cell.

## Freeze panes

1. Select the cell below the rows and after the columns that must stay in place.
2. In the inspector, under **Sheet**, choose **Freeze panes**.

The rows above and the columns before the cell stay visible while you scroll. At `A1`, Jadawel freezes the first row and the first column. Choose **Unfreeze panes** to remove the freeze.

You can also run **Freeze or unfreeze panes** from the command field.
