#!/usr/bin/env python3
"""生成 app-releases schema 2 清单：quicklaunch/latest.json。

发布顺序：先上传 zip 到 Simiely/quicklaunch 的 GitHub Release，再用本脚本生成清单并
推送到 Simiely/app-releases 的 quicklaunch/latest.json（客户端从 raw 固定地址读取）。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import zipfile
from datetime import datetime, timezone
from pathlib import Path

DEFAULT_REPO = "Simiely/quicklaunch"
APP_ID = "quicklaunch"


def fail(msg: str) -> "NoReturn":
    print(f"ERROR: {msg}", file=sys.stderr)
    raise SystemExit(1)


def main() -> int:
    ap = argparse.ArgumentParser(description="生成 QuickLaunch 更新清单（schema 2）")
    ap.add_argument("--version", required=True, help="版本号，如 0.3.1 或 v0.3.1")
    ap.add_argument("--zip", required=True, help="已构建的 QuickLaunch-<版本>-win-x64.zip")
    ap.add_argument("--out", required=True, help="输出 latest.json 路径")
    ap.add_argument("--repo", default=DEFAULT_REPO, help="安装包所在仓库，默认 Simiely/quicklaunch")
    ap.add_argument("--notes", default="", help="更新说明")
    ap.add_argument("--notes-file", default="", help="从文件读取更新说明（UTF-8）")
    ap.add_argument("--pub-date", default="", help="发布日期（默认当前 UTC 时间）")
    args = ap.parse_args()

    version = args.version.strip()
    version = version[1:] if version[:1] in ("v", "V") else version
    if not re.fullmatch(r"\d+(?:\.\d+)*", version):
        fail(f"版本号不合法：{args.version}")

    zip_path = Path(args.zip)
    if not zip_path.is_file():
        fail(f"找不到安装包：{zip_path}")
    expected_name = f"QuickLaunch-{version}-win-x64.zip"
    if zip_path.name != expected_name:
        fail(f"安装包命名应为 {expected_name}，实际为 {zip_path.name}")

    try:
        with zipfile.ZipFile(zip_path) as zf:
            bad = zf.testzip()
            if bad:
                fail(f"zip CRC 校验失败：{bad}")
            files = [
                info.filename.replace("\\", "/")
                for info in zf.infolist()
                if not info.is_dir()
            ]
            # 保留 zip 条目顺序检查：必须且只能有根目录 quicklaunch.exe。
            if files != ["quicklaunch.exe"]:
                fail(f"zip 内文件不符合约定（必须只有根目录 quicklaunch.exe）：{files}")
    except zipfile.BadZipFile as exc:
        fail(f"不是有效的 zip：{exc}")

    data = zip_path.read_bytes()
    size = len(data)
    if size <= 0 or size > 64 * 1024 * 1024:
        fail(f"安装包大小异常：{size} 字节")
    sha256 = hashlib.sha256(data).hexdigest()

    if args.notes_file:
        notes = Path(args.notes_file).read_text(encoding="utf-8").strip()
    else:
        notes = args.notes.strip()

    pub_date = args.pub_date.strip()
    if not pub_date:
        pub_date = datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")

    asset_name = expected_name
    url = f"https://github.com/{args.repo}/releases/download/v{version}/{asset_name}"
    manifest = {
        "schema": 2,
        "app": APP_ID,
        "version": version,
        "notes": notes,
        "pub_date": pub_date,
        "platforms": {
            "windows-x86_64": {
                "variant": "onefile-zip",
                "url": url,
                "size": size,
                "sha256": sha256,
            }
        },
    }

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"MANIFEST: {out}")
    print(f"VERSION: {version}")
    print(f"URL: {url}")
    print(f"SIZE: {size}")
    print(f"SHA256: {sha256}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
