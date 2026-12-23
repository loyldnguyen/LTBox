# LTBox (bản fork của loyldnguyen)

Bản này dựa trên [LTBox của miner7222](https://github.com/miner7222/LTBox) **v3.4.0**, giữ các tính năng của bản gốc và bổ sung chọn slot A/B, xóa FRP và chiếu màn hình bằng scrcpy.

Tài liệu này chỉ nói về phần được thêm hoặc thay đổi. Danh sách máy hỗ trợ và cách dùng chung xem ở [README chính](README.md) và [hướng dẫn của bản gốc](https://miner7222.github.io/ltbox).

**[Tải bản fork](https://github.com/loyldnguyen/LTBox/releases/latest) · [Báo lỗi](https://github.com/loyldnguyen/LTBox/issues)**

> [!WARNING]
> Flash firmware, đổi slot và xóa phân vùng có thể làm máy không khởi động được hoặc mất dữ liệu. Hãy sao lưu trước và kiểm tra đúng mã máy. Bạn tự chịu rủi ro khi sử dụng.

## Khác gì so với bản gốc

| Tính năng | Bản gốc | Bản fork |
| --- | --- | --- |
| Slot khi flash firmware | Luôn là slot A | Chọn slot A hoặc B |
| Đổi slot đang hoạt động mà không flash lại | Không | Có, qua EDL |
| Xóa FRP khi flash | Không | Tùy chọn, mặc định tắt |
| Chiếu và điều khiển màn hình | Không | Có, scrcpy kèm thanh công cụ |
| Bản cho Windows và Linux ARM64 | Có | Không |

## Flash firmware

### Chọn slot A hoặc B

Trình hướng dẫn flash có thêm bước **Slot**, và slot đã chọn được hiện lại ở màn hình xác nhận.

- **Slot A:** slot mặc định của gói firmware gốc.
- **Slot B:** các phân vùng `_a` trong gói được ghi sang `_b`. LTBox cũng cập nhật bảng phân vùng GPT, metadata của `super` và LUN khởi động để máy khởi động từ slot B.

Nếu ảnh firmware lớn hơn phân vùng tương ứng ở slot B, LTBox dừng trước khi ghi.

### Xóa FRP

Ở bước chọn giữ hay xóa dữ liệu có thêm ô **Xóa phân vùng FRP** (Factory Reset Protection). Ô này mặc định tắt và không phụ thuộc vào lựa chọn dữ liệu.

Chỉ dùng trên máy của bạn.

## Tab Tiện ích ADB

### Chiếu màn hình bằng scrcpy

LTBox kèm bản scrcpy 5.1 đã tùy biến, mở được ngay trong ứng dụng khi máy đang kết nối ADB. Có hai chế độ:

| Chế độ | Bitrate video | FPS tối đa |
| --- | --- | --- |
| USB | 20 Mbps | 120 |
| Wi-Fi | 12 Mbps | 60 |

Để dùng Wi-Fi, máy phải kết nối ADB với LTBox trước, và cùng mạng với máy tính.

Cửa sổ scrcpy có sẵn các nút:

- **Điều hướng:** Back, Home, Menu/Recents.
- **Phím cứng:** nguồn, tăng và giảm âm lượng.
- **Màn hình:** tắt hoặc bật màn hình của máy trong khi vẫn chiếu, xoay màn hình, ghim cửa sổ luôn ở trên.
- **File:** cài APK, gửi file vào `/sdcard/Download`.
- **Ghi lại:** chụp ảnh PNG, quay video MP4. File được lưu ra Desktop của máy tính.

### Đổi slot A/B

Chuyển slot đang hoạt động qua EDL mà không flash lại firmware. Máy có thể đang ở ADB, Fastboot hoặc EDL, và LTBox cần file loader EDL đúng với máy. Mặc định, máy tự khởi động lại vào hệ thống sau khi đổi xong.

LTBox đọc bảng phân vùng trên mọi LUN trước khi ghi. Nếu ghi lỗi giữa chừng, nó thử khôi phục các bảng đã đổi để máy không bị lẫn hai slot.

> [!IMPORTANT]
> Chỉ chuyển sang slot đã có firmware hoàn chỉnh. Đổi slot không chép firmware sang slot kia, nên slot trống hoặc thiếu phân vùng sẽ không khởi động được.

## Bản phát hành

| Hệ điều hành | Kiến trúc |
| --- | --- |
| Windows | x86_64 |
| Linux | x86_64 |
| macOS | Universal (Apple Silicon và Intel) |

- Tính năng tự cập nhật lấy bản mới từ repo fork này.
- Giao diện của các tính năng thêm vào có đủ 7 ngôn ngữ như bản gốc, gồm cả tiếng Việt.

## Build

### macOS (Apple Silicon)

```bash
brew install meson ninja cmake nasm pkg-config wget
misc/macos/build-local.sh
```

Cần thêm Xcode Command Line Tools và [rustup](https://rustup.rs/). Kết quả nằm trong `dist/macos/`. Bạn cũng có thể bấm đúp vào `misc/macos/build-local.command`.

Mặc định, scrcpy đi kèm chỉ chạy trên Apple Silicon. Để chạy cả trên máy Intel, tải artifact `scrcpy-macos-x86_64` từ GitHub Actions rồi truyền file vào:

```bash
misc/macos/build-local.sh ~/Downloads/scrcpy-macos-x86_64/scrcpy
```

### Linux x86_64 bằng Docker

```bash
docker buildx build --target export-bundle --output type=local,dest=out .
```

Kết quả nằm trong `out/LTBox-linux_x86_64/`, gồm LTBox và scrcpy. Docker chỉ dùng để build, hãy chạy chương trình trên máy Linux thật để kết nối USB.

## Ghi công và giấy phép

- [LTBox](https://github.com/miner7222/LTBox) của miner7222, giấy phép [GPL-3.0](LICENSE).
- [scrcpy](https://github.com/Genymobile/scrcpy) của Genymobile, giấy phép [Apache 2.0](vendor/scrcpy/LICENSE).

Lỗi ở các tính năng nêu trên xin báo tại repo fork này, không báo cho tác giả gốc.
