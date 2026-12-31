"""Build real guarded hosts against the generated Blood cdylibs; exercise both modes."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from xml.sax.saxutils import escape

ROOT=Path(__file__).resolve().parents[1]
LANG=sys.argv[1]
ENV={**os.environ,"GOPROXY":"off","GOSUMDB":"off","GOTOOLCHAIN":"local","GOWORK":"off",
     "CGO_ENABLED":"1","DOTNET_CLI_TELEMETRY_OPTOUT":"1","DOTNET_NOLOGO":"1"}
SLUGS={
    "c":["c_score_c_score","c_score_c_valid"],
    "cpp":["cpp_score_cpp_score","cpp_score_cpp_valid"],
    "rust":["rust_score_rs_score","rust_score_rs_valid"],
    "csharp":["csharp_score_cs_score","csharp_score_cs_valid"],
    "go":["go_score_go_score","go_score_go_isvalid"],
}
LIB_DIRS=[ROOT/"blood"/slug for slug in SLUGS[LANG]]
# Explicitly configure module and library resolution for this portable showcase.
ENV["LD_LIBRARY_PATH"]=os.pathsep.join(map(str,LIB_DIRS))
ENV["DYLD_LIBRARY_PATH"]=os.pathsep.join(map(str,LIB_DIRS))

def run(cmd, cwd=ROOT, mode="blood"):
    subprocess.run(list(map(str,cmd)),cwd=cwd,env={**ENV,"BLOOD_ANYTHING_MODE":mode},check=True,timeout=120)

def both(cmd,cwd=ROOT):
    run(cmd,cwd,"blood")
    run(cmd,cwd,"legacy")

with tempfile.TemporaryDirectory(prefix="ba-check-") as tmp:
    folder=Path(tmp)
    exe=folder/"check"
    if LANG in ("c","cpp"):
        cpp=LANG=="cpp"
        suffix=".cpp" if cpp else ".c"
        driver=folder/("check"+suffix)
        driver.write_text('''#include <stdint.h>
#include <stdbool.h>
int64_t score(int64_t,int64_t);
bool valid(int64_t);
int main(void) {
    return !(score(4,3)==11 && score(-4,3)==9 && score(2147483648LL,3)==4294967299LL
             && valid(9) && !valid(-1) && !valid(100));
}
''',encoding="utf-8")
        flags=[]
        for slug,lib in zip(SLUGS[LANG],LIB_DIRS):
            flags.extend(["-L",lib,"-lba_"+slug,"-Wl,-rpath,"+str(lib)])
        run(["g++" if cpp else "gcc","-std=c++17" if cpp else "-std=c11",ROOT/LANG/("score"+suffix),driver,*flags,"-o",exe])
        both([exe])
    elif LANG=="rust":
        driver=folder/"check.rs"
        driver.write_text(f'''#[path = "{ROOT}/rust/score.rs"]
mod legacy;
fn main() {{
    assert_eq!(legacy::score(4,3),11);
    assert_eq!(legacy::score(-4,3),9);
    assert_eq!(legacy::score(2147483648,3),4294967299);
    assert!(legacy::valid(9) && !legacy::valid(-1) && !legacy::valid(100));
}}
''',encoding="utf-8")
        flags=[]
        for lib in LIB_DIRS:
            flags.extend(["-L","native="+str(lib),"-C","link-arg=-Wl,-rpath,"+str(lib)])
        run(["rustc","--edition=2021",driver,*flags,"-o",exe])
        both([exe])
    elif LANG=="go":
        both(["go","test","-count=1","./go"])
    elif LANG=="csharp":
        (folder/"check.csproj").write_text(f'''<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework><OutputType>Exe</OutputType><UseAppHost>false</UseAppHost></PropertyGroup>
  <ItemGroup><Compile Include="{escape(str(ROOT/"csharp/Score.cs"))}" Link="Score.cs" /></ItemGroup>
</Project>
''',encoding="utf-8")
        (folder/"NuGet.Config").write_text("<configuration><packageSources><clear /></packageSources></configuration>",encoding="utf-8")
        (folder/"Program.cs").write_text('''if (Core.Score(4,3)!=11 || Core.Score(-4,3)!=9 || Core.Score(2147483648L,3)!=4294967299L
    || !Core.Valid(9) || Core.Valid(-1) || Core.Valid(100)) throw new System.Exception("scalar route mismatch");
''',encoding="utf-8")
        run(["dotnet","restore","check.csproj","--configfile","NuGet.Config","-p:NuGetAudit=false"],folder)
        run(["dotnet","build","check.csproj","--no-restore","-c","Release","-o","out"],folder)
        both(["dotnet",folder/"out/check.dll"],folder)
    else:
        raise SystemExit("unsupported host")
print(f"{LANG}: guarded Blood and retained legacy routes passed")
