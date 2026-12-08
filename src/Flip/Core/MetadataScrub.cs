using System.IO;
using System.IO.Compression;
using System.Text;
using System.Text.RegularExpressions;
using SkiaSharp;

namespace Flip.Core;

/// <summary>
/// Toglie i metadati da JPEG e WebP senza ricodificare l'immagine: i dati compressi restano identici byte per byte.
/// Ricodificare a ogni pulizia abbasserebbe la qualità (segnalazione #8).
/// </summary>
internal static class ImageMetadataScrub
{
    /// <summary>
    /// Copia un JPEG tenendo solo ciò che serve a mostrarlo uguale: tabelle, scansioni, JFIF, profilo ICC e blocco Adobe.
    /// EXIF, GPS, XMP, IPTC, commenti e le immagini accodate dopo la fine (MPF, anteprime) vengono tolti.
    /// Se la foto era ruotata via EXIF resta solo il tag Orientamento, così non si gira.
    /// Restituisce null quando il file non si lascia leggere con sicurezza: il chiamante allora ricodifica.
    /// </summary>
    internal static byte[]? StripJpeg(byte[] src)
    {
        if (src.Length < 4 || src[0] != 0xFF || src[1] != 0xD8) return null;
        if (!Probe(src, out int width, out int height, out SKEncodedOrigin origin)) return null;

        using var kept = new MemoryStream(src.Length);
        kept.Write([0xFF, 0xD8]);
        bool orientationWritten = origin == SKEncodedOrigin.TopLeft, frame = false;
        int pos = 2;
        while (true)
        {
            if (pos + 2 > src.Length || src[pos] != 0xFF) return null;
            while (pos + 1 < src.Length && src[pos + 1] == 0xFF) pos++;
            if (pos + 2 > src.Length) return null;
            byte marker = src[pos + 1];
            if (marker == 0xD9)
            {
                kept.Write([0xFF, 0xD9]);
                break;
            }
            if (marker is 0x01 or (>= 0xD0 and <= 0xD7)) { kept.Write(src, pos, 2); pos += 2; continue; }
            if (pos + 4 > src.Length) return null;
            int length = (src[pos + 2] << 8) | src[pos + 3], end = pos + 2 + length;
            if (length < 2 || end > src.Length) return null;

            bool keep = marker switch
            {
                0xE0 => HasPrefix(src, pos + 4, length - 2, "JFIF\0"),
                0xE2 => HasPrefix(src, pos + 4, length - 2, "ICC_PROFILE\0"),
                0xEE => HasPrefix(src, pos + 4, length - 2, "Adobe"),
                >= 0xE1 and <= 0xEF or 0xFE => false,
                _ => true,
            };
            if (keep && marker != 0xE0 && !orientationWritten) { kept.Write(OrientationExif((ushort)origin)); orientationWritten = true; }
            if (keep) kept.Write(src, pos, end - pos);
            if (marker is >= 0xC0 and <= 0xCF and not 0xC4 and not 0xC8 and not 0xCC) frame = true;
            pos = end;

            if (marker == 0xDA)
            {
                int scan = pos;
                while (pos + 1 < src.Length && !(src[pos] == 0xFF && src[pos + 1] is not 0x00 and not (>= 0xD0 and <= 0xD7) and not 0xFF)) pos++;
                // Un FF di riempimento subito prima del marcatore successivo resta fuori dalla scansione.
                if (pos + 1 >= src.Length) return null;
                kept.Write(src, scan, pos - scan);
            }
        }
        if (!frame) return null;

        byte[] result = kept.ToArray();
        return Probe(result, out int w, out int h, out SKEncodedOrigin o) && w == width && h == height && o == origin ? result : null;
    }

    /// <summary>
    /// Copia un WebP tenendo solo i blocchi dell'immagine (VP8/VP8L, trasparenza, animazione, profilo colore), identici.
    /// EXIF, XMP, Content Credentials e blocchi sconosciuti spariscono, insieme ai flag EXIF/XMP.
    /// Restituisce null se il file non è un WebP leggibile o se l'orientamento dipende dall'EXIF.
    /// </summary>
    internal static byte[]? StripWebp(byte[] src)
    {
        if (src.Length < 20 || Encoding.ASCII.GetString(src, 0, 4) != "RIFF" || Encoding.ASCII.GetString(src, 8, 4) != "WEBP") return null;
        if (!Probe(src, out int width, out int height, out SKEncodedOrigin origin) || origin != SKEncodedOrigin.TopLeft) return null;

        using var kept = new MemoryStream(src.Length);
        kept.Write(src, 0, 12);
        int pos = 12;
        while (pos + 8 <= src.Length)
        {
            string id = Encoding.ASCII.GetString(src, pos, 4);
            long size = BitConverter.ToUInt32(src, pos + 4);
            long end = pos + 8 + size + (size & 1);
            if (end > src.Length && pos + 8 + size == src.Length) end = src.Length; // padding finale mancante
            if (end > src.Length) return null;
            // Solo i blocchi che servono a mostrare l'immagine: EXIF, XMP, Content Credentials (C2PA) e ogni blocco sconosciuto spariscono.
            if (id is "VP8 " or "VP8L" or "VP8X" or "ALPH" or "ANIM" or "ANMF" or "ICCP")
            {
                long start = kept.Position;
                kept.Write(src, pos, (int)(end - pos));
                if (id == "VP8X" && size >= 1)
                {
                    kept.Position = start + 8;
                    kept.WriteByte((byte)(src[pos + 8] & ~0x0C)); // flag EXIF (0x08) e XMP (0x04)
                    kept.Position = kept.Length;
                }
            }
            pos = (int)end;
        }
        if (pos != src.Length) return null;

        byte[] result = kept.ToArray();
        BitConverter.TryWriteBytes(result.AsSpan(4, 4), (uint)(result.Length - 8));
        return Probe(result, out int w, out int h, out _) && w == width && h == height ? result : null;
    }

    /// <summary>Blocchi PNG che servono a mostrare l'immagine com'è: pixel, palette, trasparenza, colore, densità, animazione.</summary>
    private static readonly HashSet<string> PngDisplayChunks = new(StringComparer.Ordinal)
    {
        "IHDR", "PLTE", "IDAT", "IEND", "tRNS", "gAMA", "cHRM", "sRGB", "iCCP", "sBIT", "pHYs", "cICP", "mDCV", "cLLI", "acTL", "fcTL", "fdAT",
    };

    /// <summary>
    /// Copia un PNG tenendo solo i blocchi dell'immagine, identici byte per byte: testi, EXIF, XMP, date,
    /// Content Credentials (C2PA) e blocchi sconosciuti spariscono. Senza ricodifica il file non cresce e non cambia formato colore.
    /// Restituisce null se il file non è un PNG leggibile o se l'orientamento dipende dall'EXIF.
    /// </summary>
    internal static byte[]? StripPng(byte[] src)
    {
        ReadOnlySpan<byte> signature = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        if (src.Length < 33 || !src.AsSpan(0, 8).SequenceEqual(signature)) return null;
        if (!Probe(src, out int width, out int height, out SKEncodedOrigin origin) || origin != SKEncodedOrigin.TopLeft) return null;

        using var kept = new MemoryStream(src.Length);
        kept.Write(signature);
        int pos = 8;
        bool ended = false;
        while (pos + 12 <= src.Length)
        {
            long length = ((long)src[pos] << 24) | ((long)src[pos + 1] << 16) | ((long)src[pos + 2] << 8) | src[pos + 3];
            long end = pos + 12 + length;
            if (end > src.Length) return null;
            string id = Encoding.ASCII.GetString(src, pos + 4, 4);
            if (PngDisplayChunks.Contains(id)) kept.Write(src, pos, (int)(end - pos));
            pos = (int)end;
            if (id == "IEND") { ended = true; break; }
        }
        if (!ended) return null; // tutto ciò che segue IEND resta fuori

        byte[] result = kept.ToArray();
        return Probe(result, out int w, out int h, out _) && w == width && h == height ? result : null;
    }

    /// <summary>Un blocco APP1 con il solo tag Orientamento, nessun altro dato.</summary>
    private static byte[] OrientationExif(ushort orientation) =>
    [
        0xFF, 0xE1, 0x00, 0x22,
        (byte)'E', (byte)'x', (byte)'i', (byte)'f', 0, 0,
        (byte)'M', (byte)'M', 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08,
        0x00, 0x01,
        0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, (byte)(orientation >> 8), (byte)orientation, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    private static bool HasPrefix(byte[] data, int start, int available, string prefix) =>
        available >= prefix.Length && data.AsSpan(start, prefix.Length).SequenceEqual(Encoding.ASCII.GetBytes(prefix));

    private static bool Probe(byte[] data, out int width, out int height, out SKEncodedOrigin origin)
    {
        width = height = 0; origin = SKEncodedOrigin.TopLeft;
        using var copy = SKData.CreateCopy(data);
        using var codec = SKCodec.Create(copy);
        if (codec is null || codec.Info.Width <= 0 || codec.Info.Height <= 0) return false;
        width = codec.Info.Width; height = codec.Info.Height; origin = codec.EncodedOrigin;
        return true;
    }

    /// <summary>Vero se il JPEG contiene ancora EXIF, XMP, IPTC, commenti o altri blocchi APP non necessari.</summary>
    internal static bool JpegHasMetadata(ReadOnlySpan<byte> jpeg)
    {
        if (jpeg.Length < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8) return false;
        int pos = 2;
        while (pos + 4 <= jpeg.Length && jpeg[pos] == 0xFF)
        {
            byte marker = jpeg[pos + 1];
            if (marker == 0xFF) { pos++; continue; }
            if (marker is 0xDA or 0xD9) return false;
            if (marker is 0x01 or (>= 0xD0 and <= 0xD7)) { pos += 2; continue; }
            int length = (jpeg[pos + 2] << 8) | jpeg[pos + 3];
            if (length < 2 || pos + 2 + length > jpeg.Length) return false;
            var payload = jpeg.Slice(pos + 4, length - 2);
            bool allowed = payload.IndexOfAnyExcept((byte)0) < 0 || marker switch
            {
                0xE0 => payload.StartsWith("JFIF\0"u8),
                0xE2 => payload.StartsWith("ICC_PROFILE\0"u8),
                0xEE => payload.StartsWith("Adobe"u8),
                >= 0xE1 and <= 0xEF or 0xFE => false,
                _ => true,
            };
            if (!allowed) return true;
            pos += 2 + length;
        }
        return false;
    }

    /// <summary>
    /// Azzera sul posto, a lunghezza invariata, i blocchi APP e COM di un JPEG incorporato in un PDF.
    /// Il PDF non usa l'orientamento EXIF, quindi non serve conservarlo. Restituisce false se la struttura non è leggibile.
    /// </summary>
    internal static bool ZeroJpegMetadataInPlace(Span<byte> jpeg)
    {
        if (jpeg.Length < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8) return false;
        int pos = 2;
        while (pos + 4 <= jpeg.Length && jpeg[pos] == 0xFF)
        {
            byte marker = jpeg[pos + 1];
            if (marker == 0xFF) { pos++; continue; }
            if (marker is 0xDA or 0xD9) return true;
            if (marker is 0x01 or (>= 0xD0 and <= 0xD7)) { pos += 2; continue; }
            int length = (jpeg[pos + 2] << 8) | jpeg[pos + 3];
            if (length < 2 || pos + 2 + length > jpeg.Length) return false;
            var payload = jpeg.Slice(pos + 4, length - 2);
            bool drop = marker switch
            {
                0xE0 => !payload.StartsWith("JFIF\0"u8),
                0xE2 => !payload.StartsWith("ICC_PROFILE\0"u8),
                0xEE => !payload.StartsWith("Adobe"u8),
                >= 0xE1 and <= 0xEF or 0xFE => true,
                _ => false,
            };
            if (drop) payload.Clear();
            pos += 2 + length;
        }
        return false;
    }
}

/// <summary>
/// Pulizia profonda del PDF scritto da PDFium. Lavora a lunghezza invariata, così la tabella xref resta valida.
/// Oltre a data e programma toglie: flussi XMP di pagine e immagini anche compressi, dati privati delle applicazioni
/// (PieceInfo), autore e data delle annotazioni, EXIF/GPS delle foto JPEG incorporate.
/// Poi rilegge il file: se trova ancora metadati il file non viene creato (segnalazione #8).
/// </summary>
internal static partial class PdfMetadataScrub
{
    private static readonly Encoding Latin1 = Encoding.Latin1;

    internal static void Scrub(byte[] pdf)
    {
        foreach (var obj in Objects(pdf))
        {
            string dict = Latin1.GetString(pdf, obj.DictStart, obj.DictEnd - obj.DictStart);
            BlankEntry(pdf, obj.DictStart, obj.DictEnd, "/PieceInfo");
            if (obj.DataStart >= 0 && MetadataType().IsMatch(dict))
            {
                pdf.AsSpan(obj.DataStart, obj.DataEnd - obj.DataStart).Fill((byte)' ');
                BlankEntry(pdf, obj.DictStart, obj.DictEnd, "/Filter");
                BlankEntry(pdf, obj.DictStart, obj.DictEnd, "/DecodeParms");
                BlankEntry(pdf, obj.DictStart, obj.DictEnd, "/DL");
            }
            else if (obj.DataStart >= 0 && OnlyDctFilter().IsMatch(dict))
            {
                ImageMetadataScrub.ZeroJpegMetadataInPlace(pdf.AsSpan(obj.DataStart, obj.DataEnd - obj.DataStart));
            }
            if (IsMarkupAnnotation(dict))
            {
                BlankValue(pdf, obj.DictStart, obj.DictEnd, "/T");
                BlankValue(pdf, obj.DictStart, obj.DictEnd, "/M");
            }
        }
    }

    /// <summary>Descrive cosa resta ancora nel PDF; vuoto se è pulito.</summary>
    internal static List<string> FindLeftovers(byte[] pdf)
    {
        var found = new List<string>();
        foreach (var obj in Objects(pdf))
        {
            string dict = Latin1.GetString(pdf, obj.DictStart, obj.DictEnd - obj.DictStart);
            if (Key(dict, "/PieceInfo") >= 0) found.Add($"PieceInfo (oggetto {obj.Number})");
            if (IsMarkupAnnotation(dict) && (HasTextValue(dict, "/T") || HasTextValue(dict, "/M"))) found.Add($"autore annotazione (oggetto {obj.Number})");
            if (obj.DataStart < 0) continue;
            byte[]? data = Decode(pdf.AsSpan(obj.DataStart, obj.DataEnd - obj.DataStart), dict);
            if (data is null) continue;
            if (MetadataType().IsMatch(dict) && data.AsSpan().IndexOfAnyExcept(" \r\n\t\0"u8) >= 0) found.Add($"XMP (oggetto {obj.Number})");
            else if (DctFilter().IsMatch(dict) && ImageMetadataScrub.JpegHasMetadata(data)) found.Add($"EXIF immagine (oggetto {obj.Number})");
        }
        return found;

    }

    private static bool IsMarkupAnnotation(string dict) =>
        Key(dict, "/FT") < 0 && !Regex.IsMatch(dict, @"/Subtype\s*/Widget\b") &&
        (Regex.IsMatch(dict, @"/Type\s*/Annot\b") || Regex.IsMatch(dict, @"/Subtype\s*/(Text|FreeText|Line|Square|Circle|Polygon|PolyLine|Highlight|Underline|Squiggly|StrikeOut|Stamp|Caret|Ink|Popup|FileAttachment|Sound|Redact)\b"));

    /// <summary>Dati del flusso già decompressi: solo FlateDecode o nessun filtro, gli altri restano come sono.</summary>
    private static byte[]? Decode(ReadOnlySpan<byte> data, string dict)
    {
        if (!Regex.IsMatch(dict, @"/Filter\s*(\[\s*)?/FlateDecode\b")) return data.ToArray();
        try
        {
            using var input = new MemoryStream(data.ToArray());
            using var z = new ZLibStream(input, CompressionMode.Decompress);
            using var output = new MemoryStream();
            var buffer = new byte[81920];
            int read;
            while ((read = z.Read(buffer)) > 0)
            {
                output.Write(buffer, 0, read);
                if (output.Length > 256L * 1024 * 1024) return null;
            }
            return output.ToArray();
        }
        catch (InvalidDataException) { return null; }
    }

    private static bool HasTextValue(string text, string key)
    {
        int position = 0;
        while (Key(text, key, position) is >= 0 and var at)
        {
            int i = at + key.Length;
            position = i;
            while (i < text.Length && char.IsWhiteSpace(text[i])) i++;
            if (i >= text.Length) break;
            if (text[i] == '(')
            {
                int close = StringEnd(text, i);
                if (close > i && text.AsSpan(i + 1, close - i - 1).Trim().Length > 0) return true;
            }
            else if (text[i] == '<' && (i + 1 >= text.Length || text[i + 1] != '<'))
            {
                int close = text.IndexOf('>', i);
                if (close > i && text.AsSpan(i + 1, close - i - 1).Trim().Trim('0').Length > 0) return true;
            }
        }
        return false;
    }

    /// <summary>Indice di una chiave esatta (/T e non /Type), o -1.</summary>
    private static int Key(string text, string key, int start = 0)
    {
        while (start < text.Length && text.IndexOf(key, start, StringComparison.Ordinal) is >= 0 and var at)
        {
            int next = at + key.Length;
            if (next >= text.Length || IsDelimiter(text[next])) return at;
            start = at + 1;
        }
        return -1;
    }

    private static bool IsDelimiter(char c) => char.IsWhiteSpace(c) || c is '/' or '(' or '<' or '[' or '>' or ']' or '{' or '%';

    /// <summary>Svuota il valore testuale di una chiave (stringa o esadecimale) dentro un dizionario.</summary>
    private static void BlankValue(byte[] pdf, int start, int end, string key)
    {
        string text = Latin1.GetString(pdf, start, end - start);
        int position = 0;
        while (Key(text, key, position) is >= 0 and var at)
        {
            int i = at + key.Length;
            position = i;
            while (i < text.Length && char.IsWhiteSpace(text[i])) i++;
            if (i >= text.Length) break;
            if (text[i] == '(')
            {
                int close = StringEnd(text, i);
                if (close > i) pdf.AsSpan(start + i + 1, close - i - 1).Fill((byte)' ');
            }
            else if (text[i] == '<' && (i + 1 >= text.Length || text[i + 1] != '<'))
            {
                int close = text.IndexOf('>', i);
                if (close > i) pdf.AsSpan(start + i + 1, close - i - 1).Fill((byte)'0');
            }
        }
    }

    /// <summary>Sostituisce con spazi una chiave e il suo valore (nome, numero, riferimento, array o dizionario).</summary>
    private static void BlankEntry(byte[] pdf, int start, int end, string key)
    {
        string text = Latin1.GetString(pdf, start, end - start);
        int position = 0;
        while (Key(text, key, position) is >= 0 and var at)
        {
            int i = ValueEnd(text, at + key.Length);
            if (i <= at) return;
            pdf.AsSpan(start + at, i - at).Fill((byte)' ');
            position = i;
        }
    }

    private static int ValueEnd(string text, int i)
    {
        while (i < text.Length && char.IsWhiteSpace(text[i])) i++;
        if (i >= text.Length) return -1;
        if (text[i] == '(') return StringEnd(text, i) + 1;
        if (text[i] == '<' && i + 1 < text.Length && text[i + 1] == '<') return DictEnd(text, i);
        if (text[i] == '<') return text.IndexOf('>', i) + 1;
        if (text[i] == '[')
        {
            int depth = 0;
            for (int j = i; j < text.Length; j++)
            {
                if (text[j] == '(') { j = StringEnd(text, j); continue; }
                if (text[j] == '[') depth++;
                else if (text[j] == ']' && --depth == 0) return j + 1;
            }
            return -1;
        }
        if (text[i] == '/') i++;
        var reference = Regex.Match(text[i..], @"^\d+\s+\d+\s+R\b");
        if (reference.Success) return i + reference.Length;
        while (i < text.Length && !IsDelimiter(text[i])) i++;
        return i;
    }

    private static int StringEnd(string text, int open)
    {
        int depth = 0;
        for (int j = open; j < text.Length; j++)
        {
            if (text[j] == '\\') { j++; continue; }
            if (text[j] == '(') depth++;
            else if (text[j] == ')' && --depth == 0) return j;
        }
        return -1;
    }

    /// <summary>Fine (esclusa) del dizionario che inizia con &lt;&lt; alla posizione data.</summary>
    private static int DictEnd(string text, int open)
    {
        int depth = 0;
        for (int j = open; j + 1 < text.Length; j++)
        {
            char c = text[j];
            if (c == '(') { int close = StringEnd(text, j); if (close < 0) return -1; j = close; continue; }
            if (c == '%') { while (j < text.Length && text[j] is not '\r' and not '\n') j++; continue; }
            if (c == '<' && text[j + 1] == '<') { depth++; j++; continue; }
            if (c == '>' && text[j + 1] == '>') { depth--; j++; if (depth == 0) return j + 1; continue; }
        }
        return -1;
    }

    private readonly record struct PdfObject(int Number, int DictStart, int DictEnd, int DataStart, int DataEnd);

    /// <summary>Gli oggetti "n 0 obj" con un dizionario, e i dati del flusso se ce n'è uno.</summary>
    private static IEnumerable<PdfObject> Objects(byte[] pdf)
    {
        string text = Latin1.GetString(pdf);
        int position = 0;
        while (true)
        {
            var header = ObjectHeader().Match(text, position);
            if (!header.Success) yield break;
            int i = header.Index + header.Length;
            while (i < text.Length && char.IsWhiteSpace(text[i])) i++;
            position = i;
            if (i + 1 >= text.Length || text[i] != '<' || text[i + 1] != '<') continue;
            int dictEnd = DictEnd(text, i);
            if (dictEnd < 0) yield break;
            position = dictEnd;
            int dataStart = -1, dataEnd = -1;
            var stream = StreamKeyword().Match(text, dictEnd);
            if (stream.Success && stream.Index == dictEnd)
            {
                dataStart = stream.Index + stream.Length;
                var length = DirectLength().Match(text, i, dictEnd - i);
                int stop = text.IndexOf("endstream", dataStart, StringComparison.Ordinal);
                if (length.Success && int.TryParse(length.Groups[1].Value, out int n) && n >= 0 && dataStart + n <= text.Length) dataEnd = dataStart + n;
                else if (stop >= 0) dataEnd = stop;
                if (dataEnd < 0) yield break;
                position = dataEnd;
            }
            yield return new PdfObject(int.Parse(header.Groups[1].Value), i, dictEnd, dataStart, dataEnd);
        }
    }

    [GeneratedRegex(@"(?<![0-9])(\d+)\s+\d+\s+obj\b")] private static partial Regex ObjectHeader();
    [GeneratedRegex(@"\G\s*stream\r?\n")] private static partial Regex StreamKeyword();
    [GeneratedRegex(@"/Length\s+(\d+)\b(?!\s+\d+\s+R)")] private static partial Regex DirectLength();
    [GeneratedRegex(@"/Type\s*/Metadata\b")] private static partial Regex MetadataType();
    [GeneratedRegex(@"/Filter\s*(\[\s*)?/DCTDecode\s*\]?\s*[/>]")] private static partial Regex OnlyDctFilter();
    [GeneratedRegex(@"/Filter\s*(\[\s*(/FlateDecode\s*)?)?/DCTDecode\b")] private static partial Regex DctFilter();
}
