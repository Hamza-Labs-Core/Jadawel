# Fixing problems

## Update Jadawel

Jadawel looks for updates by itself. When one is ready, a bar under the title bar offers **Update now**.

- To look for an update yourself, run **Check for updates** from the command field, or choose **File** > **About Jadawel** > **Check for updates**.
- The bar says **You have the latest version.** when there is nothing new.
- Nothing is installed until you choose **Update now**.
- Jadawel does not update while you have changes that are not saved. Save first. See [Open and save](02-open-and-save.md).
- After the update, Jadawel opens again.

If the update fails, the bar says **Update failed.** Choose **Try again**.

## Remove Jadawel

- **Windows.** Open **Settings** > **Apps** > **Installed apps**, choose Jadawel and uninstall it. Your workbooks are not touched.

## The app warns before it opens

On macOS, the system may warn before the first launch. The archive is not signed for macOS.

## A file does not open

Jadawel shows **Error opening** with the file name and the reason, then closes.

- Check that the file is a `.xlsx`, `.ods`, `.csv` or `.tsv` file.
- A very large file or a damaged file is refused. Open it in the program that made it and save a new copy.

## A file opens read only

A line at the bottom of the grid says why. See [Open and save](02-open-and-save.md).

## A sheet with Hijri dates does not open in Excel

Sheets saved with an older Jadawel, after the **Hijri date** button was used, may be refused by Excel. Open the sheet in Jadawel, change any cell, and save a new copy. The dates are kept in the copy.

## Undo does not work

Jadawel keeps up to 128 steps or 16 MiB of history. When the limit is passed, the line *Undo unavailable* appears at the bottom of the grid.

## The sheet is cut off

The line **Incomplete grid · zoom in** means that the grid is too large to draw at this zoom. Choose **Zoom in** in the status bar.

## Nothing helps

Jadawel writes a log file with sizes and cell positions only. It has no file names, sheet names or formulas. When you report a problem, add the version from **About Jadawel**.
