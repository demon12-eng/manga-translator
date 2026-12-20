"""Check every locked Rust and npm dependency against the OSV database.

OSV covers RustSec, GitHub advisories and the OpenSSF malicious-package list
(IDs starting with MAL-). Only public package names and versions are sent.
Usage: python tools/audit_deps.py [--strict]     (exit 1 on malware, or on any hit with --strict)
"""
import json, pathlib, sys, tomllib, urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
pk = []
for lock in (ROOT / "Cargo.lock", ROOT / "app/src-tauri/Cargo.lock"):
    if lock.exists():
        for p in tomllib.loads(lock.read_text(encoding="utf-8"))["package"]:
            src = p.get("source")
            if src is None:
                continue
            if src != "registry+https://github.com/rust-lang/crates.io-index":
                print("NOT FROM CRATES.IO:", p["name"], src)
            pk.append(("crates.io", p["name"], p["version"]))
nl = ROOT / "app/ui/package-lock.json"
if nl.exists():
    for k, v in json.loads(nl.read_text(encoding="utf-8"))["packages"].items():
        if k:
            if not v.get("resolved", "https://registry.npmjs.org/").startswith("https://registry.npmjs.org/"):
                print("NOT FROM NPMJS:", k, v["resolved"])
            pk.append(("npm", k.split("node_modules/")[-1], v["version"]))
pk = sorted(set(pk))


def call(url, body=None):
    r = urllib.request.Request(url, json.dumps(body).encode() if body else None, {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=40))


hits = []
for i in range(0, len(pk), 500):
    part = pk[i : i + 500]
    q = {"queries": [{"package": {"ecosystem": e, "name": n}, "version": v} for e, n, v in part]}
    for p, r in zip(part, call("https://api.osv.dev/v1/querybatch", q)["results"]):
        hits += [(p, v["id"]) for v in r.get("vulns", [])]
mal = [h for h in hits if h[1].startswith("MAL-")]
for p, i in hits:
    d = call("https://api.osv.dev/v1/vulns/" + i)
    kind = d.get("database_specific", {}).get("severity") or (d.get("affected") or [{}])[0].get("database_specific", {}).get("informational") or "?"
    print(f"{i:22} {p[0]} {p[1]} {p[2]} [{kind}] {d.get('summary', '')[:90]}")
print(f"checked {len(pk)} packages: {len(mal)} malicious, {len(hits) - len(mal)} other advisories")
sys.exit(1 if mal or (hits and "--strict" in sys.argv) else 0)
