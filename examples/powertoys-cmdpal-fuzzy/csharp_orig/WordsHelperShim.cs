// Minimal Linux .NET 10 isolation shim so upstream PowerToys FuzzyStringMatcher.cs
// compiles verbatim without the external ToolGood.Words.Pinyin NuGet dependency.
// Program.cs sets FuzzyStringMatcher.ChinesePinYinSupport = false.
namespace ToolGood.Words.Pinyin;

internal static class WordsHelper
{
    public static bool HasChinese(string _) => false;
    public static string GetPinyin(string _) => string.Empty;
}
