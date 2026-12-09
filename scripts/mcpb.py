"""Package the hx binary as a Claude Desktop extension (.mcpb).

    python scripts/mcpb.py TARGET_DIR VERSION OUT_FILE [PLATFORM]

TARGET_DIR holds the built hx (e.g. target/release); PLATFORM is darwin,
win32 or linux (default: this machine's). A .mcpb is a zip with
manifest.json at its root; Claude Desktop installs it with a double-click.
"""
import json
import pathlib
import re
import sys
import zipfile

root = pathlib.Path(__file__).resolve().parent.parent
target, version, out = pathlib.Path(sys.argv[1]), sys.argv[2].lstrip("v"), pathlib.Path(sys.argv[3])
platform = sys.argv[4] if len(sys.argv) > 4 else {"win32": "win32", "darwin": "darwin"}.get(sys.platform, "linux")
if not re.fullmatch(r"\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?", version):
    sys.exit(f"version must be semver, got {version!r}")

exe = "hx.exe" if platform == "win32" else "hx"
binary = target / exe
if not binary.is_file():
    sys.exit(f"no {binary}: build hx first")

manifest = json.loads((root / "extension" / "manifest.json").read_text(encoding="utf-8"))
manifest["version"] = version
manifest["compatibility"]["platforms"] = [platform]

out.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("manifest.json", json.dumps(manifest, indent=2) + "\n")
    z.write(root / "studio" / "src-tauri" / "icons" / "128x128.png", "icon.png")
    info = zipfile.ZipInfo(f"server/{exe}")
    info.external_attr = 0o100755 << 16  # executable on macOS/Linux
    info.compress_type = zipfile.ZIP_DEFLATED
    z.writestr(info, binary.read_bytes())
print(f"wrote {out} (hx {version}, {platform})")
