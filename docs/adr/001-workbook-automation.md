# Workbook automation and linked controls

Accepted for issue #145.

## Decision

Jadawel will not ship a scripting runtime. Opening, recalculating, interacting with a control and saving must never run VBA, Excel 4 macros, assigned macro names, embedded objects or ActiveX. Keep VBA projects opaque on compatible macro-enabled saves. Warn before exporting to a macro-free format. A preserved project may still run when the file is opened in another application.

A form control can request one ordinary cell edit after a user gesture. Resolve a direct internal reference, apply the workbook's edit restrictions and recalculate through the normal transaction. A list reads a single row or column and writes a one-based index. Ignore external targets, executable actions and unsupported references. Keep original drawing and control parts through the existing package preservation path where possible.

## Rationale and consequences

Checklists and linked inputs work without trusting workbook authors. Macro-backed buttons remain inert and macro-defined calculations may show cached results. This keeps desktop and web behavior consistent and avoids a second formula or permissions system.

## Revisiting the decision

A future proposal would need concrete workflows that formulas and built-in commands cannot cover. Limit any prototype to explicitly invoked, locally authored sequences of allowlisted workbook edits, with bounded steps, memory and affected cells, preview and one-step undo. Exclude file, process, clipboard and network access, automatic events and workbook-supplied code. Require a separate threat review and decision before shipping.
