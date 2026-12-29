using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;
using Microsoft.CommandPalette.Extensions.Toolkit;

FuzzyStringMatcher.ChinesePinYinSupport = false;

if (args.Length >= 1 && args[0] == "--verify")
{
    var casesPath = args.Length >= 2
        ? args[1]
        : Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", ".blood-anything", "units", "fuzzy_py_rank_commands", "cases.jsonl"));
    if (!File.Exists(casesPath))
    {
        Console.Error.WriteLine($"cases.jsonl not found: {casesPath}");
        return 2;
    }
    int total = 0;
    foreach (var line in File.ReadLines(casesPath))
    {
        if (string.IsNullOrWhiteSpace(line)) continue;
        total++;
        using var doc = JsonDocument.Parse(line);
        var root = doc.RootElement;
        var payload = root.GetProperty("args_before")[0].GetProperty("v").GetString()!;
        var outcome = root.GetProperty("outcome");
        var status = outcome.GetProperty("status").GetString();
        try
        {
            var got = RankCommands(payload);
            if (status != "return")
            {
                Console.Error.WriteLine($"Case {total}: expected throw, got return: {got}");
                return 1;
            }
            var expected = outcome.GetProperty("value").GetProperty("v").GetString()!;
            if (!string.Equals(got, expected, StringComparison.Ordinal))
            {
                Console.Error.WriteLine($"Case {total}: MISMATCH\n  expected: {expected}\n  got:      {got}");
                return 1;
            }
        }
        catch (ArgumentException ex)
        {
            if (status != "throw")
            {
                Console.Error.WriteLine($"Case {total}: expected return, got throw: {ex.Message}");
                return 1;
            }
            var expMsg = outcome.GetProperty("value").GetProperty("message").GetString()!;
            if (!string.Equals(ex.Message, expMsg, StringComparison.Ordinal))
            {
                Console.Error.WriteLine($"Case {total}: error mismatch\n  expected: {expMsg}\n  got:      {ex.Message}");
                return 1;
            }
        }
    }
    Console.WriteLine($"OK: {total}/{total} recorded cases matched upstream PowerToys FuzzyStringMatcher.cs");
    return 0;
}

if (args.Length >= 1 && args[0] == "--verify-jsonl")
{
    string? line;
    while ((line = Console.In.ReadLine()) != null)
    {
        if (string.IsNullOrWhiteSpace(line)) continue;
        var payload = JsonSerializer.Deserialize<string>(line)!;
        try
        {
            var got = RankCommands(payload);
            Console.WriteLine(JsonSerializer.Serialize(new { ok = true, value = got }));
        }
        catch (ArgumentException ex)
        {
            Console.WriteLine(JsonSerializer.Serialize(new { ok = false, error_type = "ValueError", message = ex.Message }));
        }
    }
    return 0;
}

if (args.Length >= 1 && args[0] == "--server")
{
    var mode = args.Length >= 2 ? args[1] : "inproc";
    var warmup = args.Length >= 3 ? int.Parse(args[2]) : 500;
    var payloads = new List<string>();
    var parsed = new List<QueryInput>();
    string? line;
    while ((line = Console.In.ReadLine()) != null)
    {
        if (line == "---") break;
        if (string.IsNullOrWhiteSpace(line)) continue;
        payloads.Add(line);
        parsed.Add(ParseInput(line));
    }
    int n = parsed.Count;
    ulong warmChk = 0;
    if (mode == "inproc")
    {
        for (int w = 0; w < warmup; w++)
            for (int i = 0; i < n; i++)
                warmChk ^= ComputeChecksum(RankParsed(parsed[i]));
    }
    else
    {
        for (int w = 0; w < warmup; w++)
            for (int i = 0; i < n; i++)
                warmChk ^= (ulong)RankCommands(payloads[i]).Length;
    }
    Consume(warmChk);
    Console.WriteLine("READY");
    Console.Out.Flush();

    double tickToNs = 1_000_000_000.0 / Stopwatch.Frequency;
    while ((line = Console.In.ReadLine()) != null)
    {
        var t = line.Trim();
        if (t == "QUIT" || t.Length == 0) break;
        int iters = int.Parse(t);
        ulong batchChk = 0;
        long t0 = Stopwatch.GetTimestamp();
        if (mode == "inproc")
        {
            for (int i = 0; i < iters; i++)
                batchChk = unchecked(batchChk + ComputeChecksum(RankParsed(parsed[i % n])));
        }
        else
        {
            for (int i = 0; i < iters; i++)
                batchChk = unchecked(batchChk + (ulong)RankCommands(payloads[i % n]).Length);
        }
        long dtTicks = Stopwatch.GetTimestamp() - t0;
        Consume(batchChk);
        ulong dtNs = (ulong)Math.Round(dtTicks * tickToNs);
        Console.WriteLine($"{dtNs} {batchChk}");
        Console.Out.Flush();
    }
    return 0;
}

Console.Error.WriteLine("Usage: CmdPalFuzzyOrig --verify [cases.jsonl] | --verify-jsonl | --server <inproc|json> <warmup>");
return 2;

[MethodImpl(MethodImplOptions.NoInlining)]
static void Consume(ulong v)
{
    if (v == 0xDEADBEEFCAFEBABEUL) Console.Error.Write("x");
}

static ulong Rotl64(ulong x, int shift) => (x << shift) | (x >> (64 - shift));

static ulong ComputeChecksum(RankResult res)
{
    ulong h = unchecked(res.Hits * 0x9E3779B97F4A7C15UL);
    for (int idx = 0; idx < res.Top.Count; idx++)
    {
        var e = res.Top[idx];
        h = unchecked(Rotl64(h, 7) ^ (e.Index * 0xBF58476D1CE4E5B9UL));
        h = unchecked(Rotl64(h, 11) ^ ((ulong)(long)e.Score * 0x94D049BB133111EBUL));
        for (int pi = 0; pi < e.Positions.Count; pi++)
            h = unchecked(h * 31UL + (ulong)e.Positions[pi]);
    }
    return h;
}

static QueryInput ParseInput(string payloadJson)
{
    JsonDocument doc;
    try
    {
        doc = JsonDocument.Parse(payloadJson);
    }
    catch (JsonException)
    {
        throw new ArgumentException("invalid JSON payload");
    }
    using (doc)
    {
        var root = doc.RootElement;
        if (root.ValueKind != JsonValueKind.Object)
            throw new ArgumentException("expected JSON object");
        if (!root.TryGetProperty("query", out var qEl) || qEl.ValueKind != JsonValueKind.String)
            throw new ArgumentException("invalid query");
        if (!root.TryGetProperty("contiguous", out var cEl) || (cEl.ValueKind != JsonValueKind.True && cEl.ValueKind != JsonValueKind.False))
            throw new ArgumentException("invalid contiguous");
        if (!root.TryGetProperty("limit", out var lEl) || lEl.ValueKind != JsonValueKind.Number || !lEl.TryGetInt32(out var limit) || limit < 0 || limit > 1000)
            throw new ArgumentException("invalid limit");
        if (!root.TryGetProperty("items", out var itemsEl) || itemsEl.ValueKind != JsonValueKind.Array)
            throw new ArgumentException("invalid items");
        var items = new string[itemsEl.GetArrayLength()];
        int idx = 0;
        foreach (var el in itemsEl.EnumerateArray())
        {
            if (el.ValueKind != JsonValueKind.String)
                throw new ArgumentException("invalid items");
            items[idx++] = el.GetString()!;
        }
        return new QueryInput(qEl.GetString()!, cEl.GetBoolean(), limit, items);
    }
}

static RankResult RankParsed(QueryInput input)
{
    bool allowNonContig = !input.Contiguous;
    var matches = new List<MatchEntry>();
    for (int i = 0; i < input.Items.Length; i++)
    {
        var (score, positions) = FuzzyStringMatcher.ScoreFuzzyWithPositions(
            input.Query,
            input.Items[i],
            allowNonContiguousMatches: allowNonContig,
            removeDiacritics: false);
        if (score > 0)
            matches.Add(new MatchEntry((ulong)i, score, positions));
    }
    matches.Sort(static (a, b) =>
    {
        int cmp = b.Score.CompareTo(a.Score);
        return cmp != 0 ? cmp : a.Index.CompareTo(b.Index);
    });
    ulong hits = (ulong)matches.Count;
    int take = Math.Min(matches.Count, input.Limit);
    return new RankResult(hits, matches.GetRange(0, take));
}

static string RankCommands(string payloadJson)
{
    var input = ParseInput(payloadJson);
    var res = RankParsed(input);
    var sb = new StringBuilder(128);
    sb.Append("{\"hits\":").Append(res.Hits).Append(",\"top\":[");
    for (int i = 0; i < res.Top.Count; i++)
    {
        if (i > 0) sb.Append(',');
        var e = res.Top[i];
        sb.Append("{\"i\":").Append(e.Index).Append(",\"s\":").Append(e.Score).Append(",\"p\":[");
        for (int pi = 0; pi < e.Positions.Count; pi++)
        {
            if (pi > 0) sb.Append(',');
            sb.Append(e.Positions[pi]);
        }
        sb.Append("]}");
    }
    sb.Append("]}");
    return sb.ToString();
}

sealed record QueryInput(string Query, bool Contiguous, int Limit, string[] Items);
readonly record struct MatchEntry(ulong Index, int Score, List<int> Positions);
sealed record RankResult(ulong Hits, List<MatchEntry> Top);
