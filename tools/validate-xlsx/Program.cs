// SPDX-License-Identifier: MPL-2.0
// Checks the workbooks in a folder against the schema of Excel. For CI only.
using DocumentFormat.OpenXml;
using DocumentFormat.OpenXml.Packaging;
using DocumentFormat.OpenXml.Validation;

var files = Directory.GetFiles(args[0], "*.xlsx").Order().ToArray();
if (files.Length == 0)
{
    Console.Error.WriteLine("no workbooks to check");
    return 1;
}
var failed = 0;
foreach (var file in files)
{
    using var book = SpreadsheetDocument.Open(file, false);
    var errors = new OpenXmlValidator(FileFormatVersions.Microsoft365).Validate(book).ToList();
    Console.WriteLine($"{Path.GetFileName(file)}: {errors.Count} errors");
    foreach (var error in errors.Take(20))
    {
        Console.WriteLine($"  {error.Part?.Uri} {error.Path?.XPath}: {error.Description}");
    }
    failed += errors.Count;
}
return failed == 0 ? 0 : 1;
