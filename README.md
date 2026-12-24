# CX350 RCP

Bàn điều khiển (ROP) cho nhiều camera Panasonic AG-CX350, chạy trên Windows, TriCaster và trình duyệt.

- Một ROP cho mỗi camera: iris, gain, shutter, white balance, pedestal, gamma, knee, matrix, detail...
- Zoom, focus, preset, và dynamic preset có keypoint (bản 2)
- AUTO và AUTO MATCH theo hình (bản 2.1)
- Scope: waveform, RGB parade, vectorscope, histogram từ NDI, TriCaster hoặc ảnh xem trước của camera
- Điều khiển từ điện thoại, máy khác qua trình duyệt

## Tải về

Vào mục **Releases**. Bản mới nhất là 2.1. Hướng dẫn nằm trong tệp `HUONG-DAN.txt` của mỗi gói.

## Mã nguồn

| Thư mục | Nội dung |
|---|---|
| `v2-rust` | Bản 2.1, viết bằng Rust |
| `v1-go` | Bản 1.7, viết bằng Go, và công cụ CX350 Remote 1.1 (`v1-go/remote`) |

Build bản 2 cho Windows từ Linux (cần Rust và mingw-w64):

```sh
cd v2-rust
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
python3 packaging/pack.py
```

Build bản 1 (cần Go và Python 3): `cd v1-go && ./packaging/build.sh`

Kiểm thử: `cargo test` trong `v2-rust`, `go test ./...` trong `v1-go`.

## Tình trạng

Phần chỉnh màu, gain, white balance đã chạy với CX350 thật. Zoom, preset, dynamic preset, sao chép thông số, AUTO và
AUTO MATCH mới kiểm thử với camera giả lập.

## Ghi nguồn

- Phông chữ Be Vietnam Pro: SIL Open Font License 1.1 (`fonts/OFL.txt`)
- Nhận diện khuôn mặt: SeetaFace / rustface, BSD 2-Clause (`v2-rust/assets/face-LICENSE.txt`)
- Giao thức P2: dựa theo elianterelle/p2-camera-connection và magichao326/panasonic-hc-x2-control (MIT)
- NDI® is a registered trademark of Vizrt NDI AB. Thư viện NDI không kèm theo ứng dụng.
