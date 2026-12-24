#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"

(cd src-tauri && cargo test i18n)

python3 - <<'EOF'
import pathlib, re, sys, tomllib

data = tomllib.loads(pathlib.Path("locales/ru.toml").read_text("utf-8"))
flat = set()
def walk(d, p=""):
    for k, v in d.items():
        full = f"{p}.{k}" if p else k
        walk(v, full) if isinstance(v, dict) else flat.add(full)
walk(data)

plurals = {"zero", "one", "few", "many", "other"}
def plural_base(k):
    parts = k.rsplit(".", 1)
    return parts[0] if len(parts) == 2 and parts[1] in plurals else None

valid = flat | {b for k in flat if (b := plural_base(k))}

used = set()
for p in list(pathlib.Path("frontend").rglob("*")) + list(pathlib.Path("src-tauri/src").rglob("*.rs")):
    if not p.is_file() or "vendor" in p.parts:
        continue
    text = p.read_text("utf-8", errors="ignore")
    if p.suffix == ".html":
        used.update(re.findall(r'data-i18n(?:-[a-z]+)?="([^"]+)"', text))
    elif p.suffix == ".js":
        used.update(re.findall(r'(?<![\w.])(?:t|tp)\(\s*["\']([^"\']+)["\']', text))
        used.update(re.findall(r'runAction\([^)]*,\s*["\']([^"\']+)["\'],?\s*\)', text))
    elif p.suffix == ".rs":
        used.update(re.findall(r'i18n::(?:t|tf|tp)\(\s*"([^"]+)"', text))

missing = sorted(used - valid)
unused = sorted(k for k in flat if k not in used and plural_base(k) not in used)
print(f"TOML keys: {len(flat)} | Referenced: {len(used)}")
print("MISSING:", missing or "OK")
print("UNUSED:", unused or "OK")
sys.exit(1 if (missing or unused) else 0)
EOF
