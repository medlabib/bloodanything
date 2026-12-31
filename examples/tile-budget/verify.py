"""Build both CLI variants in a disposable project; verify real C/Blood behavior."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
SLUG = "tile_core_c_remaining_tiles"
def run(cmd, cwd, data=None):
    return subprocess.run([str(x) for x in cmd], cwd=cwd, input=data, text=True, capture_output=True, check=True).stdout

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--bin",type=Path,default=HERE.parents[1]/"target/release/blood-anything")
    parser.add_argument("--legacy-only",action="store_true")
    args=parser.parse_args()
    binary=args.bin.resolve()
    with tempfile.TemporaryDirectory(prefix="ba-tilebudget-") as tmp:
        project=Path(tmp)/"project"
        shutil.copytree(HERE,project,ignore=shutil.ignore_patterns("build","blood",".blood-anything","__pycache__"))
        build=project/"build";build.mkdir()
        cc=os.environ.get("CC","cc")
        legacy=build/"tilebudget-legacy"
        run([cc,"-std=c11","-Wall","-Wextra","-Werror","-O2","tilebudget.c","tile_core.c","-o",legacy],project)
        batch="8192,4096,16\n31,0,16\n100,101,16\n0,0,1\nbad input\n"
        expected=[{"ok":True,"remaining_tiles":256,"remaining_bytes":4096},{"ok":True,"remaining_tiles":1,"remaining_bytes":31},
            {"ok":False,"error":"invalid budget"},{"ok":True,"remaining_tiles":0,"remaining_bytes":0},{"ok":False,"error":"invalid input"}]
        assert [json.loads(x) for x in run([legacy,"--batch"],project,batch).splitlines()]==expected
        assert json.loads(run([legacy,"--budget","8192","4096","16"],project))==expected[0]
        print("Legacy CLI: 6/6 checks passed")
        if args.legacy_only:return
        run([binary,"register-adapter",project,project/"contract.json"],project)
        recorded=json.loads(run([binary,"record",project,SLUG,"--inputs",project/"inputs.jsonl","--json"],project))
        run([binary,"bridge",project,SLUG],project)
        pkg=project/"blood"/SLUG
        shutil.copyfile(project/"port.blood",pkg/"port.blood")
        gate=json.loads(run([binary,"gate",project,SLUG,"--release","--json"],project))
        assert gate["passed"] and gate["cases_matched"]==recorded["cases_recorded"]
        audit=json.loads(run([binary,"audit",project,SLUG,"--json"],project))
        assert audit["receipt_current"]
        fuzz=json.loads(run([binary,"fuzz",project,SLUG,"--iterations","100","--shrink","--json"],project))
        assert fuzz["divergences_found"]==0, fuzz
        bridged=build/"tilebudget-blood"
        run([cc,"-std=c11","-Wall","-Wextra","-Werror","-O2","-DUSE_BLOOD","-I",pkg,"tilebudget.c",
            "-L",pkg,"-lba_"+SLUG,"-Wl,-rpath,"+str(pkg),"-o",bridged],project)
        assert run([bridged,"--batch"],project,batch)==run([legacy,"--batch"],project,batch)
        assert run([bridged,"--budget","8192","4096","16"],project)==run([legacy,"--budget","8192","4096","16"],project)
        cases=[json.loads(x)["args"] for x in (project/"inputs.jsonl").read_text().splitlines()]
        oracle_input="\n".join(json.dumps(q) for q in cases)+"\n"
        assert run([bridged,"--oracle"],project,oracle_input)==run([legacy,"--oracle"],project,oracle_input)
        print(f"Gate: {gate['cases_matched']}/{gate['cases_total']}; fuzz: {fuzz['iterations']} iterations, zero divergences; C and Blood-backed full CLI parity passed")
if __name__=="__main__":
    try:main()
    except subprocess.CalledProcessError as e:
        print(e.stdout or "",e.stderr or "",sep="\n")
        raise
