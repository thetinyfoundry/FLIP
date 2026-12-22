using Flip.Core;
using System.Diagnostics;
using System.IO;
using System.Text.Json;
using UglyToad.PdfPig;
using UglyToad.PdfPig.DocumentLayoutAnalysis.TextExtractor;
using UglyToad.PdfPig.Exceptions;

namespace Flip;

internal static class PdfWorker
{
    internal const string Switch = "--pdf-worker";
    internal enum Operation { Count, Text, AllPages, Page, Metadata }
    internal sealed record Result(int Count, string[] Pages, string[] Fields);

    // Called before the UI, settings, hooks and single-instance mutex.
    internal static int Run(string[] args)
    {
        if (args.Length != 4 || !Enum.TryParse<Operation>(args[1], out var operation) ||
            !Enum.IsDefined(operation) || !int.TryParse(args[2], out int page) ||
            !Path.IsPathFullyQualified(args[3])) return 2;
        try
        {
            using var pdf = PdfDocument.Open(args[3]);
            int count = pdf.NumberOfPages;
            string[] pages = [], fields = [];
            switch (operation)
            {
                case Operation.Text when count > 200:
                    return 103;
                case Operation.Text:
                case Operation.AllPages:
                    pages = pdf.GetPages().Select(p => ContentOrderTextExtractor.GetText(p)).ToArray();
                    break;
                case Operation.Page:
                    if (page < 1 || page > count) return 104;
                    pages = [ContentOrderTextExtractor.GetText(pdf.GetPage(page))];
                    break;
                case Operation.Metadata:
                    var info = pdf.Information;
                    fields = new[] { ("Title", info.Title), ("Author", info.Author), ("Subject", info.Subject),
                        ("Keywords", info.Keywords), ("Creator", info.Creator), ("Producer", info.Producer) }
                        .Where(pair => !string.IsNullOrWhiteSpace(pair.Item2)).Select(pair => pair.Item1).ToArray();
                    break;
            }
            using var output = Console.OpenStandardOutput();
            JsonSerializer.Serialize(output, new Result(count, pages, fields));
            return 0;
        }
        catch (PdfDocumentEncryptedException) { return 105; }
        catch (UnauthorizedAccessException) { return 106; }
        catch (FileNotFoundException) { return 107; }
        catch (DirectoryNotFoundException) { return 107; }
        catch (Exception) { return 108; }
    }

    internal static Result Read(string path, Operation operation, CancellationToken token = default, int page = 0)
    {
        token.ThrowIfCancellationRequested();
        string host = Environment.ProcessPath ?? throw new IOException("FLIP: host non disponibile.");
        var start = new ProcessStartInfo(host)
        {
            WorkingDirectory = AppContext.BaseDirectory,
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true
        };
        if (Path.GetFileName(host).Equals("dotnet.exe", StringComparison.OrdinalIgnoreCase))
            start.ArgumentList.Add(typeof(PdfWorker).Assembly.Location);
        start.ArgumentList.Add(Switch);
        start.ArgumentList.Add(operation.ToString());
        start.ArgumentList.Add(page.ToString(System.Globalization.CultureInfo.InvariantCulture));
        start.ArgumentList.Add(Path.GetFullPath(path));

        using var child = Process.Start(start) ?? throw new IOException(Loc.T("Lettore PDF non avviato.", "Could not start PDF reader."));
        using var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(
            operation is Operation.Text or Operation.AllPages ? 5 : 2));
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(timeout.Token, token);
        using var registration = stop.Token.Register(() =>
        {
            try { child.Kill(); }
            catch (InvalidOperationException) { }
            catch (System.ComponentModel.Win32Exception) { }
        });
        var drain = child.StandardError.BaseStream.CopyToAsync(Stream.Null);
        Result? result = null;
        try
        {
            result = JsonSerializer.Deserialize<Result>(child.StandardOutput.BaseStream);
        }
        catch (JsonException) { /* A stopped reader may leave an incomplete response. */ }
        finally
        {
            child.StandardOutput.Close();
            child.WaitForExit();
            drain.GetAwaiter().GetResult();
        }
        token.ThrowIfCancellationRequested();
        if (timeout.IsCancellationRequested)
            throw new IOException(Loc.T("Tempo di lettura PDF scaduto. Riprova con meno pagine.", "PDF reading timed out. Try fewer pages."));
        if (child.ExitCode == 0 && result != null) return result;
        Evidence.Log("pdf.reader.failed", new { operation, child.ExitCode });
        throw new IOException(child.ExitCode switch
        {
            103 => Loc.T("PDF oltre il limite di 200 pagine.", "PDF exceeds the 200-page limit."),
            104 => Loc.T("Pagina PDF non disponibile.", "PDF page unavailable."),
            105 => Loc.T("PDF protetto. Apri una copia sbloccata.", "Protected PDF. Open an unlocked copy."),
            106 or 107 => Loc.T("Impossibile leggere il PDF. Verifica accesso e disponibilità del file.", "Cannot read PDF. Check file access and availability."),
            108 => Loc.T("Impossibile leggere il PDF. Verifica che il file sia completo e accessibile.", "Cannot read the PDF. Check that the file is complete and accessible."),
            _ => Loc.T("Il lettore PDF si è interrotto. Riprova o apri un altro documento.", "The PDF reader stopped. Retry or open another document.")
        });
    }
}
