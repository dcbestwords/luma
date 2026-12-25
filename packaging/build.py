#!/usr/bin/env python3
"""Luma 启动器打包脚本：生成 NSIS 安装包与便携版 zip。

用法:
    python packaging/build.py                # 构建 release 并打包两个产物
    python packaging/build.py --skip-build   # 复用现有 target/release/luma.exe
    python packaging/build.py --makensis "D:\\tools\\makensis.exe"

产物（默认输出到 dist/）:
    LumaLauncher-<版本>-setup.exe      安装包（当前用户安装，无需管理员权限）
    LumaLauncher-<版本>-portable.zip   便携版（解压即用，数据保存在程序目录 LumaData）
    SHA256SUMS.txt                     两个产物的校验值
"""

from __future__ import annotations

import argparse
import hashlib
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGING = ROOT / "packaging"
DIST = ROOT / "dist"
NSI = PACKAGING / "installer.nsi"
README_TEMPLATE = PACKAGING / "readme.txt"
ICON = ROOT / "assets" / "icon.ico"
RELEASE_EXE = ROOT / "target" / "release" / "luma.exe"
README_NAME = "使用说明.txt"
PORTABLE_MARKER = "portable.txt"
WELCOME_BMP_NAME = "welcome.bmp"

PORTABLE_DATA_NOTE = (
    "  本包为便携版：网址数据 links.json、使用记录 usage.json、设置 config.json 与图标缓存\n"
    "  全部保存在程序目录的 LumaData 文件夹中，整个文件夹可以复制到其他电脑或 U 盘继续使用。"
)
INSTALLER_DATA_NOTE = (
    "  网址数据 links.json、使用记录 usage.json、设置 config.json 与图标缓存保存在\n"
    "  %APPDATA%\\Luma（即 C:\\Users\\<用户名>\\AppData\\Roaming\\Luma）。"
)
PORTABLE_UNINSTALL_NOTE = "  便携版没有卸载程序：退出程序后直接删除整个文件夹即可（数据随之删除）。"
INSTALLER_UNINSTALL_NOTE = (
    "  通过「开始菜单 → Luma 启动器 → 卸载 Luma 启动器」或\n"
    "  「设置 → 应用 → 已安装的应用 → Luma 启动器」卸载；卸载时可选择是否保留个人数据。"
)


def crate_version() -> str:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.MULTILINE)
    if not match:
        raise SystemExit("无法从 Cargo.toml 读取版本号")
    return match.group(1)


def run(command: list[str], cwd: Path | None = None) -> None:
    print("$", " ".join(str(part) for part in command), flush=True)
    result = subprocess.run(command, cwd=cwd)
    if result.returncode != 0:
        raise SystemExit(f"命令失败（退出码 {result.returncode}）")


def build_release() -> None:
    run(["cargo", "build", "--release"], cwd=ROOT)


def readme(version: str, portable: bool) -> str:
    template = README_TEMPLATE.read_text(encoding="utf-8")
    extra = (
        f"  {PORTABLE_MARKER:<14}便携版标记：数据保存在程序目录的 LumaData 中\n"
        if portable
        else ""
    )
    return template.format(
        version=version,
        extra=extra,
        data_note=PORTABLE_DATA_NOTE if portable else INSTALLER_DATA_NOTE,
        uninstall_note=PORTABLE_UNINSTALL_NOTE if portable else INSTALLER_UNINSTALL_NOTE,
    )


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def decode_rgba_png(path: Path) -> tuple[int, int, list[bytes]]:
    """Minimal 8-bit RGBA PNG decoder (no interlacing), enough for assets/icon.png."""
    import struct
    import zlib

    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit(f"{path} 不是 PNG 文件")
    pos, idat, header = 8, b"", None
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        tag = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if tag == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif tag == b"IDAT":
            idat += body
    width, height, depth, colour, _, _, interlace = header
    if (depth, colour, interlace) != (8, 6, 0):
        raise SystemExit(f"{path} 需要 8 位 RGBA 且非隔行扫描")
    raw = zlib.decompress(idat)
    stride = width * 4
    rows: list[bytes] = []
    previous = bytearray(stride)
    offset = 0
    for _ in range(height):
        filter_type = raw[offset]
        offset += 1
        line = bytearray(raw[offset : offset + stride])
        offset += stride
        if filter_type == 1:
            for x in range(4, stride):
                line[x] = (line[x] + line[x - 4]) & 0xFF
        elif filter_type == 2:
            for x in range(stride):
                line[x] = (line[x] + previous[x]) & 0xFF
        elif filter_type == 3:
            for x in range(stride):
                left = line[x - 4] if x >= 4 else 0
                line[x] = (line[x] + ((left + previous[x]) >> 1)) & 0xFF
        elif filter_type == 4:
            for x in range(stride):
                left = line[x - 4] if x >= 4 else 0
                up = previous[x]
                up_left = previous[x - 4] if x >= 4 else 0
                p = abs(up - up_left)
                q = abs(left - up_left)
                r = abs(left + up - 2 * up_left)
                predictor = left if (p <= q and p <= r) else (up if q <= r else up_left)
                line[x] = (line[x] + predictor) & 0xFF
        rows.append(bytes(line))
        previous = line
    return width, height, rows


def welcome_bitmap() -> bytes:
    """Dark welcome/finish sidebar (164×314, the size MUI expects) with the app icon."""
    import struct

    width, height = 164, 314
    icon_size = 96
    icon_w, icon_h, rows = decode_rgba_png(ROOT / "assets" / "icon.png")
    top = (0x1B, 0x1E, 0x27)
    bottom = (0x0E, 0x10, 0x15)
    icon_x = (width - icon_size) // 2
    icon_y = 56
    pixels = bytearray()
    for y in range(height - 1, -1, -1):  # BMP rows are stored bottom-up
        ratio = y / (height - 1)
        base = tuple(round(top[i] + (bottom[i] - top[i]) * ratio) for i in range(3))
        for x in range(width):
            red, green, blue = base
            if icon_y <= y < icon_y + icon_size and icon_x <= x < icon_x + icon_size:
                source = rows[(y - icon_y) * icon_h // icon_size]
                index = ((x - icon_x) * icon_w // icon_size) * 4
                alpha = source[index + 3] / 255
                red = round(source[index] * alpha + red * (1 - alpha))
                green = round(source[index + 1] * alpha + green * (1 - alpha))
                blue = round(source[index + 2] * alpha + blue * (1 - alpha))
            pixels += bytes((blue, green, red))
    row_size = (width * 3 + 3) // 4 * 4
    padding = b"\x00" * (row_size - width * 3)
    body = bytearray()
    for row in range(height):
        body += pixels[row * width * 3 : (row + 1) * width * 3] + padding
    file_header = struct.pack("<2sIHHI", b"BM", 14 + 40 + len(body), 0, 0, 54)
    info_header = struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(body), 2835, 2835, 0, 0)
    return file_header + info_header + bytes(body)


def stage_files(version: str, stage: Path) -> None:
    if stage.exists():
        shutil.rmtree(stage)
    stage.mkdir(parents=True)
    shutil.copy2(RELEASE_EXE, stage / "luma.exe")
    shutil.copy2(ICON, stage / "luma.ico")
    (stage / WELCOME_BMP_NAME).write_bytes(welcome_bitmap())
    (stage / README_NAME).write_text(readme(version, portable=False), encoding="utf-8")


def build_portable(version: str, out_dir: Path) -> Path:
    folder_name = f"LumaLauncher-{version}-portable"
    work = out_dir / ".portable"
    if work.exists():
        shutil.rmtree(work)
    folder = work / folder_name
    folder.mkdir(parents=True)
    shutil.copy2(RELEASE_EXE, folder / "luma.exe")
    shutil.copy2(ICON, folder / "luma.ico")
    (folder / PORTABLE_MARKER).write_text(
        "便携版标记文件。\n存在该文件时，Luma 的全部数据保存在程序目录的 LumaData 文件夹中。\n删除该文件后，Luma 会改回使用 %APPDATA%\\Luma。\n",
        encoding="utf-8",
    )
    (folder / README_NAME).write_text(readme(version, portable=True), encoding="utf-8")

    archive = out_dir / f"{folder_name}.zip"
    if archive.exists():
        archive.unlink()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as bundle:
        for path in sorted(folder.rglob("*")):
            bundle.write(path, arcname=str(Path(folder_name) / path.relative_to(folder)))
    shutil.rmtree(work)
    return archive


def find_makensis(explicit: str | None) -> Path:
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    bundled = ROOT / ".tools" / "nsis-3.11" / "makensis.exe"
    candidates.append(bundled)
    which = shutil.which("makensis")
    if which:
        candidates.append(Path(which))
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise SystemExit(
        "未找到 makensis.exe。请安装 NSIS（https://nsis.sourceforge.io/），"
        "或用 --makensis 指定路径，或把便携版 NSIS 解压到 .tools/nsis-3.11/。"
    )


def build_installer(version: str, stage: Path, out_dir: Path, makensis: Path) -> Path:
    setup = out_dir / f"LumaLauncher-{version}-setup.exe"
    if setup.exists():
        setup.unlink()
    command = (
        f'"{makensis}" /V3 '
        f'/DSTAGE_DIR="{stage}" '
        f'/DOUT_FILE="{setup}" '
        f'/DAPP_VERSION={version} '
        f'"{NSI}"'
    )
    print("$", command, flush=True)
    result = subprocess.run(command, shell=True, cwd=ROOT)
    if result.returncode != 0 or not setup.is_file():
        raise SystemExit(f"makensis 失败（退出码 {result.returncode}）")
    return setup


def main() -> int:
    parser = argparse.ArgumentParser(description="打包 Luma 启动器的安装包与便携版")
    parser.add_argument("--skip-build", action="store_true", help="跳过 cargo build --release")
    parser.add_argument("--makensis", help="makensis.exe 的路径")
    parser.add_argument("--out-dir", default=str(DIST), help="输出目录（默认 dist/）")
    args = parser.parse_args()

    version = crate_version()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if not args.skip_build:
        build_release()
    if not RELEASE_EXE.is_file():
        raise SystemExit(f"缺少 {RELEASE_EXE}，请先执行 cargo build --release")
    if not ICON.is_file():
        raise SystemExit(f"缺少 {ICON}（由 assets/icon.png 生成）")

    stage = out_dir / ".stage"
    stage_files(version, stage)
    portable = build_portable(version, out_dir)
    setup = build_installer(version, stage, out_dir, find_makensis(args.makensis))
    shutil.rmtree(stage, ignore_errors=True)

    artifacts = [setup, portable]
    checksums = out_dir / "SHA256SUMS.txt"
    checksums.write_text(
        "".join(f"{sha256(path)}  {path.name}\n" for path in artifacts), encoding="utf-8"
    )

    print("\n打包完成：")
    for path in artifacts:
        print(f"  {path}  {path.stat().st_size / 1024 / 1024:.2f} MB")
    print(f"  {checksums}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
