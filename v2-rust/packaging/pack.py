"""Zip the Windows program with its guide."""
import zipfile
from pathlib import Path

exe = Path("target/x86_64-pc-windows-gnu/release/cx350-rcp.exe").read_bytes()
guide = Path("HUONG-DAN.txt").read_text().replace("\n", "\r\n").encode("utf-8-sig")
bat = b'@echo off\r\nstart "" "%~dp0CX350 RCP 2.exe" -browser\r\n'
Path("dist").mkdir(exist_ok=True)
with zipfile.ZipFile("dist/CX350-RCP-2.1-Windows.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for name, data in (("CX350 RCP 2.exe", exe), ("Mo bang trinh duyet.bat", bat), ("HUONG-DAN.txt", guide), ("Giay phep nhan dien khuon mat.txt", Path("assets/face-LICENSE.txt").read_bytes())):
        z.writestr("CX350 RCP 2/" + name, data)
