"""Join the two Mac builds into one universal app and zip both packages."""
import struct
import zipfile
from pathlib import Path

PLIST = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>CX350 RCP</string>
<key>CFBundleIdentifier</key><string>local.cx350rcp</string>
<key>CFBundleExecutable</key><string>cx350rcp</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.7</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>LSUIElement</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Kết nối tới camera trong mạng nội bộ.</string>
</dict></plist>
"""
ALIGN = 14  # 16 KiB pages

slices = [Path(f"build/mac-{a}").read_bytes() for a in ("amd64", "arm64")]
head, body, at = struct.pack(">II", 0xCAFEBABE, len(slices)), b"", 1 << ALIGN
for s in slices:
    cpu, sub = struct.unpack("<II", s[4:12])
    head += struct.pack(">IIIII", cpu, sub, at, len(s), ALIGN)
    padded = s + b"\0" * (-len(s) % (1 << ALIGN))
    body, at = body + padded, at + len(padded)
binary = head.ljust(1 << ALIGN, b"\0") + body[: len(body) - (-len(slices[-1]) % (1 << ALIGN)) or None]

png = Path("packaging/icon.png").read_bytes()
icns = b"icns" + struct.pack(">I", 16 + len(png)) + b"ic10" + struct.pack(">I", 8 + len(png)) + png


def add(z, name, data, mode=0o644):
    info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
    info.create_system, info.external_attr, info.compress_type = 3, (0o100000 | mode) << 16, zipfile.ZIP_DEFLATED
    z.writestr(info, data)


guide = Path("HUONG-DAN.txt").read_text().replace("\n", "\r\n").encode("utf-8-sig")
with zipfile.ZipFile("dist/CX350-RCP-Windows.zip", "w") as z:
    add(z, "CX350 RCP/CX350 RCP.exe", Path("build/CX350 RCP.exe").read_bytes())
    add(z, "CX350 RCP/Mo bang trinh duyet.bat", Path("packaging/browser.bat").read_bytes().replace(b"\n", b"\r\n"))
    add(z, "CX350 RCP/HUONG-DAN.txt", guide)
with zipfile.ZipFile("dist/CX350-RCP-Mac.zip", "w") as z:
    app = "CX350 RCP/CX350 RCP.app/Contents/"
    add(z, app + "Info.plist", PLIST)
    add(z, app + "MacOS/cx350rcp", binary, 0o755)
    add(z, app + "Resources/icon.icns", icns)
    add(z, "CX350 RCP/HUONG-DAN.txt", guide)
with zipfile.ZipFile("dist/CX350-Remote-Windows.zip", "w") as z:
    add(z, "CX350 Remote/CX350 Remote.exe", Path("build/CX350 Remote.exe").read_bytes())
    add(z, "CX350 Remote/Khoi dong nhanh.bat", Path("packaging/startup.bat").read_bytes().replace(b"\n", b"\r\n"))
    add(z, "CX350 Remote/HUONG-DAN.txt", Path("HUONG-DAN-REMOTE.txt").read_text().replace("\n", "\r\n").encode("utf-8-sig"))
