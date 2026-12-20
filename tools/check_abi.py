#!/usr/bin/env python3
"""Compare the C runtime ABI the generated corpus expects against what the
Rust runtime (crates/mlss-recomp-rt) actually exports.

Reports:
  * symbols the generated C calls/reads that Rust does not define
  * arity mismatches (header prototype vs Rust `extern "C" fn`)
  * global type-size mismatches (e.g. C `uint32_t` vs Rust `bool`)

No ROM needed.  Usage (from repo root):
    python3 tools/check_abi.py [--header recomp-mlss/framework/include/runtime_arm.h]
                               [--c-dir recomp-mlss/generated_c]
Exit status is 1 if any hard mismatch is found, so it can gate CI.
"""
import argparse, pathlib, re, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

def strip_comments(s):
    s = re.sub(r"/\*.*?\*/", "", s, flags=re.S)
    return re.sub(r"//[^\n]*", "", s)

def parse_header(path):
    txt = strip_comments(path.read_text(errors="replace"))
    protos = {}
    # e.g.  void runtime_msr_cpsr(uint32_t value, uint32_t mask);
    for m in re.finditer(r"\b([A-Za-z_][\w \*]*?)\b\s*\*?\s*(\b(?:runtime|arm|bus|cpsr)_\w+)\s*\(([^)]*)\)\s*;", txt):
        name, args = m.group(2), m.group(3).strip()
        n = 0 if args in ("", "void") else args.count(",") + 1
        protos[name] = n
    globals_ = {}
    for m in re.finditer(r"\bextern\s+(?:GBARECOMP_\w+\s+)?([\w ]+?)\s+\**\s*(g_\w+)\s*(?:\[[^\]]*\])?\s*;", txt):
        globals_[m.group(2)] = m.group(1).strip()
    return protos, globals_

def parse_rust(rt_src):
    fns, statics = {}, {}
    for f in rt_src.rglob("*.rs"):
        t = f.read_text(errors="replace")
        for m in re.finditer(r'#\[no_mangle\]\s*pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+(\w+)\s*\(([^)]*)\)', t):
            args = m.group(2).strip()
            fns[m.group(1)] = 0 if not args else len([a for a in args.split(",") if a.strip()])
        for m in re.finditer(r'#\[no_mangle\]\s*pub\s+static\s+mut\s+(\w+)\s*:\s*([^=;]+)', t):
            statics[m.group(1)] = m.group(2).strip()
    return fns, statics

C_SIZE = {"uint32_t": 4, "unsigned": 4, "int": 4, "uint64_t": 8, "unsigned long long": 8,
          "uint8_t": 1, "bool": 1}
RS_SIZE = {"u32": 4, "i32": 4, "u64": 8, "u8": 1, "bool": 1, "usize": 8}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--header", default=str(ROOT / "recomp-mlss/framework/include/runtime_arm.h"))
    ap.add_argument("--c-dir", default=str(ROOT / "recomp-mlss/generated_c"))
    ap.add_argument("--rt-src", default=str(ROOT / "crates/mlss-recomp-rt/src"))
    a = ap.parse_args()

    protos, cglobals = parse_header(pathlib.Path(a.header))
    fns, statics = parse_rust(pathlib.Path(a.rt_src))
    bad = 0

    print("== arity mismatches (header vs Rust) ==")
    for name, n in sorted(protos.items()):
        if name in fns and fns[name] != n:
            print(f"  {name}: C takes {n} arg(s), Rust takes {fns[name]}"); bad += 1
    print("== global size mismatches ==")
    for name, ctype in sorted(cglobals.items()):
        if name in statics:
            cs, rs = C_SIZE.get(ctype), RS_SIZE.get(statics[name])
            if cs and rs and cs != rs:
                print(f"  {name}: C `{ctype}` ({cs}B) vs Rust `{statics[name]}` ({rs}B)"); bad += 1

    cdir = pathlib.Path(a.c_dir)
    used = {}
    if cdir.is_dir():
        pat = re.compile(r"\b((?:runtime|arm|bus|cpsr)_\w+|g_(?:runtime|bios)\w+)\b")
        for f in sorted(cdir.glob("*.c")):
            for sym in set(pat.findall(strip_comments(f.read_text(errors="replace")))):
                used[sym] = used.get(sym, 0) + 1
        print(f"== symbols used by {len(list(cdir.glob('*.c')))} generated C files but not defined in Rust ==")
        for sym in sorted(used):
            if sym.endswith("_") or sym == "runtime_arm":
                continue   # token-pasting prefixes / header name, not symbols
            if sym not in fns and sym not in statics:
                kind = "proto" if sym in protos else ("global" if sym in cglobals else "?")
                print(f"  {sym}  ({kind}, used in {used[sym]} file(s))")
    else:
        print(f"(skipping C scan: {cdir} not found)")
    print(f"\n{bad} hard mismatch(es)")
    sys.exit(1 if bad else 0)

if __name__ == "__main__":
    main()
