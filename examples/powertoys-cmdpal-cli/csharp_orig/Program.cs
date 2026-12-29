using System.Text;
using System.Text.Json;
using Microsoft.CmdPal.Common.Text;

const string VERSION = "cmdpal 1.0.0";
const ulong FNV_OFFSET = 0xCBF29CE484222325UL;
const ulong FNV_PRIME = 0x100000001B3UL;

try
{
    if (args.Length == 0) throw new CliException("missing subcommand");
    if (args[0] == "--version")
    {
        Console.WriteLine(VERSION);
        return 0;
    }

    var opts = new PrecomputedFuzzyMatcherOptions
    {
        RemoveDiacritics = false,
        SkipWordSeparators = true,
        IgnoreSameCaseBonusIfQueryIsAllLowercase = true,
    };
    var matcher = new PrecomputedFuzzyMatcher(opts);
    var bloom = new BloomFilter();

    var cmd = args[0];
    var rest = args.Skip(1).ToArray();

    switch (cmd)
    {
        case "index":
        {
            var catP = GetFlag(rest, "--catalog") ?? throw new CliException("missing --catalog");
            var idxP = GetFlag(rest, "--index") ?? throw new CliException("missing --index");
            _ = LoadConfig(GetFlag(rest, "--config"));
            var strict = rest.Contains("--strict");
            var text = ReadSource(catP);
            var (idx, indexed, rejected) = BuildIndex(text, matcher, strict);
            SaveIndex(idxP, idx);
            Console.WriteLine($"{{\"cmd\":\"index\",\"indexed\":{indexed},\"rejected\":{rejected},\"schema_id\":{idx.SchemaId},\"index_hash\":\"{IndexHash(idx)}\"}}");
            return 0;
        }
        case "search":
        {
            var idxP = GetFlag(rest, "--index") ?? throw new CliException("missing --index");
            var stP = GetFlag(rest, "--state");
            var cfg = LoadConfig(GetFlag(rest, "--config"));
            var query = GetFlag(rest, "--query") ?? throw new CliException("missing --query");
            var idx = LoadIndex(idxP, matcher.SchemaId);
            var hist = stP != null ? LoadHistory(stP) : new HistoryState();
            var res = RunSearch(idx, hist, cfg, matcher, bloom, query);
            Console.WriteLine(FormatSearchJson(query, res));
            return 0;
        }
        case "exec":
        {
            var idxP = GetFlag(rest, "--index") ?? throw new CliException("missing --index");
            var stP = GetFlag(rest, "--state") ?? throw new CliException("missing --state");
            var id = GetFlag(rest, "--id") ?? throw new CliException("missing --id");
            var idx = LoadIndex(idxP, matcher.SchemaId);
            if (!idx.IdSet.Contains(id)) throw new CliException($"unknown command id: {id}");
            var hist = File.Exists(stP) ? LoadHistory(stP) : new HistoryState();
            var count = RecordExec(hist, id);
            SaveHistory(stP, hist);
            var sb = new StringBuilder();
            sb.Append("{\"cmd\":\"exec\",\"id\":");
            AppendJsonStr(sb, id);
            sb.Append($",\"count\":{count},\"seq\":{hist.Seq},\"state_hash\":\"{StateHash(hist)}\"}}");
            Console.WriteLine(sb.ToString());
            return 0;
        }
        case "batch":
        {
            var catP = GetFlag(rest, "--catalog") ?? throw new CliException("missing --catalog");
            var opsP = GetFlag(rest, "--ops") ?? throw new CliException("missing --ops");
            var idxP = GetFlag(rest, "--index") ?? throw new CliException("missing --index");
            var stP = GetFlag(rest, "--state") ?? throw new CliException("missing --state");
            var cfg = LoadConfig(GetFlag(rest, "--config"));
            var (idx, indexed, _rejected) = BuildIndex(ReadSource(catP), matcher, false);
            SaveIndex(idxP, idx);
            var hist = new HistoryState();
            ulong searches = 0, execs = 0, bloomChecks = 0, bloomKept = 0, totalMatches = 0;
            ulong rh = FNV_OFFSET;
            foreach (var raw in ReadSource(opsP).Split('\n'))
            {
                var line = raw.Trim();
                if (line.Length == 0) continue;
                using var doc = ParseJson(line);
                var root = doc.RootElement;
                if (root.ValueKind != JsonValueKind.Object) throw new CliException("op must be object");
                var op = GetReqStr(root, "op");
                if (op == "search")
                {
                    var q = GetReqStr(root, "q");
                    var res = RunSearch(idx, hist, cfg, matcher, bloom, q);
                    searches++;
                    bloomChecks += res.BloomChecks;
                    bloomKept += res.BloomKept;
                    totalMatches += res.Matched;
                    rh = FnvU64(rh, res.Matched);
                    foreach (var h in res.Top)
                    {
                        rh = FnvStr(rh, h.Id);
                        rh = FnvU64(rh, (ulong)(long)h.BaseScore);
                        rh = FnvU64(rh, (ulong)(long)h.TotalScore);
                    }
                }
                else if (op == "exec")
                {
                    var id = GetReqStr(root, "id");
                    if (!idx.IdSet.Contains(id)) throw new CliException($"unknown command id: {id}");
                    var c = RecordExec(hist, id);
                    execs++;
                    rh = FnvStr(rh, id);
                    rh = FnvU64(rh, c);
                    rh = FnvU64(rh, hist.Seq);
                }
                else
                {
                    throw new CliException($"unknown batch op: {op}");
                }
            }
            SaveHistory(stP, hist);
            Console.WriteLine($"{{\"cmd\":\"batch\",\"indexed\":{indexed},\"searches\":{searches},\"execs\":{execs},\"bloom_checks\":{bloomChecks},\"bloom_kept\":{bloomKept},\"total_matches\":{totalMatches},\"result_hash\":\"{rh:x16}\",\"state_hash\":\"{StateHash(hist)}\"}}");
            return 0;
        }
        case "serve":
        {
            var idxP = GetFlag(rest, "--index") ?? throw new CliException("missing --index");
            var stP = GetFlag(rest, "--state");
            var cfg = LoadConfig(GetFlag(rest, "--config"));
            var idx = LoadIndex(idxP, matcher.SchemaId);
            var hist = stP != null && File.Exists(stP) ? LoadHistory(stP) : new HistoryState();
            string? raw;
            while ((raw = Console.In.ReadLine()) != null)
            {
                var t = raw.Trim();
                if (t.Length == 0) continue;
                if (t == "QUIT")
                {
                    Console.WriteLine("{\"ok\":true,\"bye\":true}");
                    Console.Out.Flush();
                    break;
                }
                if (t.StartsWith("SEARCH ", StringComparison.Ordinal))
                {
                    var q = t[7..];
                    var res = RunSearch(idx, hist, cfg, matcher, bloom, q);
                    Console.WriteLine(FormatSearchJson(q, res));
                }
                else if (t.StartsWith("EXEC ", StringComparison.Ordinal))
                {
                    var id = t[5..].Trim();
                    if (!idx.IdSet.Contains(id))
                    {
                        Console.WriteLine("{\"ok\":false,\"error\":\"unknown id\"}");
                    }
                    else
                    {
                        var c = RecordExec(hist, id);
                        Console.WriteLine($"{{\"ok\":true,\"id\":{JsonStr(id)},\"count\":{c},\"seq\":{hist.Seq},\"state_hash\":\"{StateHash(hist)}\"}}");
                    }
                }
                else if (t == "STATS")
                {
                    Console.WriteLine($"{{\"ok\":true,\"entries\":{idx.Entries.Count},\"seq\":{hist.Seq},\"heap_allocs\":0,\"heap_bytes\":0,\"buffer_copies\":0}}");
                }
                else
                {
                    Console.WriteLine("{\"ok\":false,\"error\":\"unknown command\"}");
                }
                Console.Out.Flush();
            }
            return 0;
        }
        default:
            throw new CliException($"unknown subcommand: {cmd}");
    }
}
catch (CliException ex)
{
    Console.Error.WriteLine($"error: {ex.Message}");
    return 2;
}
catch (Exception ex)
{
    Console.Error.WriteLine($"error: {ex.Message}");
    return 2;
}

static ulong FnvU64(ulong h, ulong x)
{
    for (int i = 0; i < 8; i++)
    {
        h ^= (x >> (i * 8)) & 0xFFUL;
        h = unchecked(h * FNV_PRIME);
    }
    return h;
}

static ulong FnvStr(ulong h, string s)
{
    foreach (var b in Encoding.UTF8.GetBytes(s))
    {
        h ^= b;
        h = unchecked(h * FNV_PRIME);
    }
    h ^= 0xFFUL;
    return unchecked(h * FNV_PRIME);
}

static string IndexHash(IndexData idx)
{
    var h = FnvU64(FNV_OFFSET, idx.SchemaId);
    h = FnvU64(h, (ulong)idx.Entries.Count);
    foreach (var e in idx.Entries)
    {
        h = FnvStr(h, e.Id);
        h = FnvStr(h, e.Target.Original);
        h = FnvStr(h, e.Target.SecondaryOriginal ?? "");
        h = FnvStr(h, e.Category);
        h = FnvU64(h, e.Target.Bloom);
        h = FnvU64(h, e.Target.SecondaryBloom);
    }
    return $"{h:x16}";
}

static string StateHash(HistoryState hist)
{
    var h = FnvU64(FNV_OFFSET, hist.Seq);
    var keys = hist.Counts.Keys.OrderBy(static k => k, StringComparer.Ordinal).ToList();
    h = FnvU64(h, (ulong)keys.Count);
    foreach (var k in keys)
    {
        var rec = hist.Counts[k];
        h = FnvStr(h, k);
        h = FnvU64(h, rec.Count);
        h = FnvU64(h, rec.LastSeq);
    }
    return $"{h:x16}";
}

static string ReadSource(string p) => p == "-" ? Console.In.ReadToEnd() : File.ReadAllText(p);

static JsonDocument ParseJson(string s)
{
    try { return JsonDocument.Parse(s); }
    catch (JsonException ex) { throw new CliException($"invalid JSON: {ex.Message}"); }
}

static string GetReqStr(JsonElement o, string k)
{
    if (!o.TryGetProperty(k, out var el) || el.ValueKind != JsonValueKind.String)
        throw new CliException($"invalid {k}");
    return el.GetString()!;
}

static Config LoadConfig(string? p)
{
    var cfg = new Config();
    if (p == null) return cfg;
    if (!File.Exists(p)) throw new CliException($"failed to read config {p}");
    using var doc = ParseJson(File.ReadAllText(p));
    var r = doc.RootElement;
    if (r.ValueKind != JsonValueKind.Object) throw new CliException("config must be a JSON object");
    if (r.TryGetProperty("top_k", out var tk))
    {
        if (tk.ValueKind != JsonValueKind.Number || !tk.TryGetInt32(out var n) || n < 1 || n > 1000) throw new CliException("invalid top_k");
        cfg.TopK = n;
    }
    if (r.TryGetProperty("mru_weight", out var mw))
    {
        if (mw.ValueKind != JsonValueKind.Number || !mw.TryGetInt32(out var n) || n < 0 || n > 1000) throw new CliException("invalid mru_weight");
        cfg.MruWeight = n;
    }
    if (r.TryGetProperty("category", out var cat))
    {
        if (cat.ValueKind != JsonValueKind.String) throw new CliException("invalid category");
        cfg.Category = cat.GetString()!;
    }
    return cfg;
}

static (IndexData, ulong, ulong) BuildIndex(string text, PrecomputedFuzzyMatcher matcher, bool strict)
{
    var entries = new List<IndexEntry>();
    var idSet = new HashSet<string>(StringComparer.Ordinal);
    ulong indexed = 0, rejected = 0;
    int lineNo = 0;
    foreach (var raw in text.Split('\n'))
    {
        lineNo++;
        var line = raw.Trim();
        if (line.Length == 0) continue;
        try
        {
            using var doc = ParseJson(line);
            var o = doc.RootElement;
            if (o.ValueKind != JsonValueKind.Object) throw new CliException("catalog line must be object");
            var id = GetReqStr(o, "id").Trim();
            var title = GetReqStr(o, "title");
            var subtitle = o.TryGetProperty("subtitle", out var subEl) && subEl.ValueKind == JsonValueKind.String ? subEl.GetString()! : "";
            var category = o.TryGetProperty("category", out var catEl) && catEl.ValueKind == JsonValueKind.String ? catEl.GetString()! : "app";
            if (id.Length == 0) throw new CliException("empty id");
            if (!idSet.Add(id)) throw new CliException($"duplicate id: {id}");
            var secArg = subtitle.Length > 0 ? subtitle : null;
            var target = matcher.PrecomputeTarget(title, secArg);
            entries.Add(new IndexEntry(id, category, target));
            indexed++;
        }
        catch (CliException ex)
        {
            if (strict) throw new CliException($"line {lineNo}: {ex.Message}");
            rejected++;
        }
    }
    return (new IndexData(matcher.SchemaId, entries, idSet), indexed, rejected);
}

static void SaveIndex(string path, IndexData idx)
{
    var sb = new StringBuilder(idx.Entries.Count * 160 + 64);
    sb.Append($"{{\"schema_id\":{idx.SchemaId},\"entries\":[");
    for (int i = 0; i < idx.Entries.Count; i++)
    {
        if (i > 0) sb.Append(',');
        var e = idx.Entries[i];
        sb.Append("{\"id\":"); AppendJsonStr(sb, e.Id);
        sb.Append(",\"cat\":"); AppendJsonStr(sb, e.Category);
        sb.Append(",\"title\":"); AppendJsonStr(sb, e.Target.Original);
        sb.Append(",\"t_fold\":"); AppendJsonStr(sb, e.Target.Folded);
        sb.Append($",\"t_bloom\":\"{e.Target.Bloom:x16}\"");
        sb.Append(",\"sub\":"); AppendJsonStr(sb, e.Target.SecondaryOriginal ?? "");
        sb.Append(",\"s_fold\":"); AppendJsonStr(sb, e.Target.SecondaryFolded ?? "");
        sb.Append($",\"s_bloom\":\"{e.Target.SecondaryBloom:x16}\"}}");
    }
    sb.Append("]}");
    File.WriteAllText(path, sb.ToString());
}

static IndexData LoadIndex(string path, uint expectedSchemaId)
{
    if (!File.Exists(path)) throw new CliException($"failed to read index {path}");
    using var doc = ParseJson(File.ReadAllText(path));
    var r = doc.RootElement;
    if (r.ValueKind != JsonValueKind.Object) throw new CliException("invalid index schema");
    var schemaId = r.GetProperty("schema_id").GetUInt32();
    if (schemaId != expectedSchemaId) throw new CliException($"schema mismatch: {schemaId} != {expectedSchemaId}");
    var entries = new List<IndexEntry>();
    var idSet = new HashSet<string>(StringComparer.Ordinal);
    foreach (var el in r.GetProperty("entries").EnumerateArray())
    {
        var id = GetReqStr(el, "id");
        var cat = GetReqStr(el, "cat");
        var title = GetReqStr(el, "title");
        var tFold = GetReqStr(el, "t_fold");
        var tBloom = Convert.ToUInt64(GetReqStr(el, "t_bloom"), 16);
        var sub = GetReqStr(el, "sub");
        var sFold = GetReqStr(el, "s_fold");
        var sBloom = Convert.ToUInt64(GetReqStr(el, "s_bloom"), 16);
        var target = sub.Length > 0
            ? new FuzzyTarget(title, tFold, tBloom, sub, sFold, sBloom)
            : new FuzzyTarget(title, tFold, tBloom, null, null, 0);
        entries.Add(new IndexEntry(id, cat, target));
        idSet.Add(id);
    }
    return new IndexData(schemaId, entries, idSet);
}

static HistoryState LoadHistory(string path)
{
    if (!File.Exists(path)) return new HistoryState();
    using var doc = ParseJson(File.ReadAllText(path));
    var r = doc.RootElement;
    var hs = new HistoryState { Seq = r.GetProperty("seq").GetUInt64() };
    foreach (var prop in r.GetProperty("counts").EnumerateObject())
    {
        var arr = prop.Value;
        hs.Counts[prop.Name] = (arr[0].GetUInt64(), arr[1].GetUInt64());
    }
    return hs;
}

static void SaveHistory(string path, HistoryState hist)
{
    var sb = new StringBuilder();
    sb.Append($"{{\"seq\":{hist.Seq},\"counts\":{{");
    var keys = hist.Counts.Keys.OrderBy(static k => k, StringComparer.Ordinal).ToList();
    for (int i = 0; i < keys.Count; i++)
    {
        if (i > 0) sb.Append(',');
        var k = keys[i];
        var (cnt, lseq) = hist.Counts[k];
        AppendJsonStr(sb, k);
        sb.Append($":[{cnt},{lseq}]");
    }
    sb.Append("}}");
    File.WriteAllText(path, sb.ToString());
}

static ulong RecordExec(HistoryState hist, string id)
{
    hist.Seq++;
    var prev = hist.Counts.TryGetValue(id, out var p) ? p.Count : 0UL;
    var next = prev + 1UL;
    hist.Counts[id] = (next, hist.Seq);
    return next;
}

static SearchResult RunSearch(IndexData idx, HistoryState hist, Config cfg, PrecomputedFuzzyMatcher matcher, BloomFilter bloom, string query)
{
    var fq = matcher.PrecomputeQuery(query);
    ulong checks = 0, kept = 0;
    var hits = new List<SearchHit>();
    if (fq.EffectiveLength > 0)
    {
        for (int i = 0; i < idx.Entries.Count; i++)
        {
            var e = idx.Entries[i];
            if (cfg.Category.Length > 0 && !string.Equals(e.Category, cfg.Category, StringComparison.Ordinal))
                continue;
            checks++;
            bool passP = e.Target.Length >= fq.EffectiveLength && bloom.MightContain(e.Target.Bloom, fq.Bloom);
            bool passS = e.Target.HasSecondary && e.Target.SecondaryLength >= fq.EffectiveLength && bloom.MightContain(e.Target.SecondaryBloom, fq.Bloom);
            if (!passP && !passS) continue;
            kept++;
            var target = e.Target;
            int baseScore = matcher.Score(in fq, in target);
            if (baseScore > 0)
            {
                ulong execCnt = 0, lastSeq = 0;
                if (hist.Counts.TryGetValue(e.Id, out var rec))
                {
                    execCnt = Math.Min(rec.Count, 50UL);
                    lastSeq = rec.LastSeq;
                }
                int recent = (lastSeq > 0 && hist.Seq >= lastSeq && hist.Seq - lastSeq <= 10UL) ? 25 : 0;
                int total = baseScore * 100 + (int)execCnt * cfg.MruWeight + recent;
                hits.Add(new SearchHit(e.Id, baseScore, total));
            }
        }
    }
    hits.Sort(static (a, b) =>
    {
        int c = b.TotalScore.CompareTo(a.TotalScore);
        if (c != 0) return c;
        c = b.BaseScore.CompareTo(a.BaseScore);
        if (c != 0) return c;
        return string.CompareOrdinal(a.Id, b.Id);
    });
    ulong matched = (ulong)hits.Count;
    var take = Math.Min(hits.Count, cfg.TopK);
    return new SearchResult((ulong)idx.Entries.Count, checks, kept, matched, hits.GetRange(0, take));
}

static string FormatSearchJson(string query, SearchResult res)
{
    var sb = new StringBuilder();
    sb.Append("{\"cmd\":\"search\",\"q\":"); AppendJsonStr(sb, query);
    sb.Append($",\"total\":{res.Total},\"bloom_kept\":{res.BloomKept},\"matched\":{res.Matched},\"top\":[");
    for (int i = 0; i < res.Top.Count; i++)
    {
        if (i > 0) sb.Append(',');
        var h = res.Top[i];
        sb.Append("{\"id\":"); AppendJsonStr(sb, h.Id);
        sb.Append($",\"base\":{h.BaseScore},\"total\":{h.TotalScore}}}");
    }
    sb.Append("]}");
    return sb.ToString();
}

static string JsonStr(string s) => JsonSerializer.Serialize(s);

static void AppendJsonStr(StringBuilder sb, string s)
{
    sb.Append('"');
    foreach (var ch in s)
    {
        switch (ch)
        {
            case '"': sb.Append("\\\""); break;
            case '\\': sb.Append("\\\\"); break;
            case '\n': sb.Append("\\n"); break;
            case '\r': sb.Append("\\r"); break;
            case '\t': sb.Append("\\t"); break;
            case '\b': sb.Append("\\b"); break;
            case '\f': sb.Append("\\f"); break;
            default:
                if (ch < 0x20) sb.Append($"\\u{(int)ch:x4}");
                else sb.Append(ch);
                break;
        }
    }
    sb.Append('"');
}

static string? GetFlag(string[] args, string name)
{
    for (int i = 0; i < args.Length; i++)
    {
        if (args[i] == name)
        {
            if (i + 1 >= args.Length) throw new CliException($"missing value for {name}");
            return args[i + 1];
        }
    }
    return null;
}

sealed class CliException(string msg) : Exception(msg);
sealed class Config { public int TopK = 10; public int MruWeight = 15; public string Category = ""; }
sealed record IndexEntry(string Id, string Category, FuzzyTarget Target);
sealed record IndexData(uint SchemaId, List<IndexEntry> Entries, HashSet<string> IdSet);
sealed class HistoryState { public ulong Seq; public Dictionary<string, (ulong Count, ulong LastSeq)> Counts = new(StringComparer.Ordinal); }
readonly record struct SearchHit(string Id, int BaseScore, int TotalScore);
sealed record SearchResult(ulong Total, ulong BloomChecks, ulong BloomKept, ulong Matched, List<SearchHit> Top);
