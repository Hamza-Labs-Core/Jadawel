// SPDX-License-Identifier: MPL-2.0
// Checks every `name.after.xlsx` in a folder with the Open XML SDK. A problem counts only
// if `name.before.xlsx`, the file that was opened, does not have it already. Other files are
// new ones, which must have no problems at all.
using DocumentFormat.OpenXml;
using DocumentFormat.OpenXml.Packaging;
using DocumentFormat.OpenXml.Validation;

var failures = 0;
var files = Directory.GetFiles(args[0], "*.xlsx").Where(file => !file.EndsWith(".before.xlsx")).Order().ToList();
foreach (var after in files)
{
    var before = after.Replace(".after.xlsx", ".before.xlsx");
    var old = before == after ? [] : Problems(before);
    if (old.Any(problem => problem.Where == "package"))
    {
        // The SDK gives up on such files, so it says nothing about their other parts.
        Console.WriteLine($"{Path.GetFileName(before)}: not checked in full: {old[0].Description}");
    }
    var known = old.Select(problem => problem.Description).ToHashSet();
    foreach (var (where, description) in Problems(after))
    {
        if (!known.Contains(description))
        {
            failures++;
            Console.WriteLine($"{Path.GetFileName(after)}: {where}: {description}");
        }
    }
}
Console.WriteLine($"{files.Count} files, {failures} new problems");
return failures == 0 && files.Count > 0 ? 0 : 1;

static List<(string Where, string Description)> Problems(string path)
{
    try
    {
        using var document = SpreadsheetDocument.Open(path, false);
        var validator = new OpenXmlValidator(FileFormatVersions.Microsoft365);
        return validator
            .Validate(document)
            .Select(error => ($"{error.Part?.Uri} {error.Path?.XPath}", error.Description))
            .ToList();
    }
    catch (Exception error) when (error is OpenXmlPackageException or InvalidDataException or InvalidOperationException or System.Xml.XmlException)
    {
        return [("package", error.Message)];
    }
}
