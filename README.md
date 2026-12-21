# Tron PDF Viewer & Editor v1.5 — Pure Rust Edition

Phiên bản viết mới **100% thuần Rust** của **Tron PDF Viewer & Editor v1.5** (không phụ thuộc Python, PyQt6, PyMuPDF hay PyHanko), đóng gói thành **1 tệp thực thi độc lập duy nhất (~15 MB)** chạy trực tiếp trên **Windows x64** và **Linux x64**.

---

## 🏗️ Kiến trúc kỹ thuật (Cross-platform Windows & Linux)

| Thành phần | Công nghệ thuần Rust | Vai trò |
| --- | --- | --- |
| **Giao diện Desktop (GUI)** | `eframe` + `egui` | Đa nền tảng Windows & Linux, HiDPI sắc nét, hỗ trợ bộ gõ tiếng Việt IME (Unikey / IBus / Fcitx) |
| **Render PDF & Văn bản** | `pdfium-render` + `flate2` | Nén và nhúng trực tiếp `pdfium.dll` / `libpdfium.so` vào binary qua `build.rs`; giải nén cache tức thì khi khởi chạy |
| **Chỉnh sửa cấu trúc PDF** | `lopdf` + `ttf-parser` | Sắp xếp/Chèn/Xóa/Trích xuất/Xoay/Cắt trang, đính kèm tệp, chú thích, bảng biểu, Leader Callout, nhúng Font TrueType Type0 CIDFont (`Identity-H`) hiển thị đầy đủ tiếng Việt Unicode |
| **Ký số USB Token** | `cryptoki` + `cms` + `x509-cert` + `der` + `sha2` | Tự động tìm `.dll`/`.so` PKCS#11 (Viettel, VNPT, BKAV, Bit4id/Ban Cơ yếu), đọc chứng thư trên token, ký số CMS/PKCS#7 kèm ảnh chữ ký (đơn lẻ & hàng loạt `Signed_PDFs/`) |
| **Xác thực chữ ký số** | `signatures.rs` (`lopdf` + `cms` + `x509-cert`) | Kiểm tra toàn vẹn `ByteRange` SHA-1/256/384/512 và trình xem chi tiết chứng thư X.509 |
| **In ấn hệ thống** | `printing.rs` (Win32 GDI/Winspool & Linux CUPS `lp`) | Xem trước bản in trực tiếp, đồng bộ đầy đủ `DEVMODEW` + `dmDriverExtra` từ hộp thoại *Thuộc tính...* của máy in (hỗ trợ chuẩn in 2 mặt Cạnh dài/Cạnh ngắn), dải trang, chẵn/lẻ, Collate, thang xám |
| **Single-Instance IPC** | `single_instance.rs` (Named Pipe / Unix Domain Socket) | Tự động gộp các tệp PDF mở từ Explorer/CLI vào các tab trên cửa sổ đang chạy & hiển thị con trỏ bàn tay mở/nắm chuẩn trên Windows |

---

## ✨ Điểm nhấn tính năng V1.5 Pure Rust

- **Xem & Điều hướng**: Multi-tab (tab đang mở tô vàng `#FFF9C4`), kéo-thả tệp `.pdf`, chế độ xem cuộn liên tục (*Continuous*) & từng trang (*Single*), tìm kiếm toàn văn, nhận diện liên kết nội bộ & plain URL, Toàn màn hình (`F11`/`Esc`), ghi nhớ trạng thái cửa sổ (**Maximize / Normal**).
- **19 Công cụ Chú thích & Soạn thảo trực tiếp**:
  - `Hand Tool`, `Select Text`, `Snapshot` (chụp vùng chọn vào Clipboard).
  - `Typewriter` & `Text Box`: gõ tiếng Việt Unicode trực tiếp trên trang, hỗ trợ **chia nhiều cột (`Tab`)** và **chế độ Bảng (Table)**, tùy chỉnh Font, cỡ chữ, **B**/*I*/<u>U</u>/<s>S</s>, căn lề, màu chữ & màu viền.
  - `Leader Tool`: vẽ mũi tên dẫn ghi chú 3 bước chuẩn `/FreeTextCallout` + `/CL` tương thích hai chiều với bản Python, Acrobat và PDF-XChange.
  - `Sticky Note`, `Highlight`, `Underline`, `Strikeout`, `Line`, `Arrow`, `Rectangle`, `Oval`, `Pencil`, `Eraser`, `Stamp`, `Image Signature`, `USB Token Sign Box`.
  - Sao chép / Dán đối tượng chú thích (`Ctrl+C` / `Ctrl+V`) giữa các trang và giữa các tài liệu đang mở; nhấn `Esc` ở mọi công cụ/cửa sổ thuộc tính để quay về **Hand Tool**.
- **Tổ chức trang trực quan**:
  - **Sắp xếp trang (`Ctrl+Shift+M`)**: lưới ảnh thu nhỏ + khung xem trước lớn + **kéo-thả (Drag & Drop)** đổi thứ tự trang, đảo ngược trang, chuyển nhanh tới vị trí bất kỳ.
  - **Chèn trang (`Ctrl+Shift+I`)** từ tệp ngoài hoặc từ một tab PDF khác đang mở; Chèn trang trắng, Trích xuất, Xóa, Xoay, Cắt lề, Đính kèm tệp, Trích xuất văn bản / OCR.
- **An toàn dữ liệu**: Hỏi lưu đối với cả tài liệu mới chưa lưu (`Ctrl+N`), cảnh báo khi lưu đè PDF đã ký số và cảnh báo khi đóng nhiều tab (kèm tùy chọn *"Không hỏi lại lần sau"*).

---

## 🛠️ Chuẩn bị thư viện PDFium & Biên dịch

### 1. Đặt thư viện PDFium vào `libs/`
Tải bản dựng sẵn miễn phí từ [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases):
- **Windows x64**: tải `pdfium-win-x64.tgz` → giải nén `bin/pdfium.dll` vào `libs/pdfium.dll`.
- **Linux x64**: tải `pdfium-linux-x64.tgz` → giải nén `lib/libpdfium.so` vào `libs/libpdfium.so` (hoặc dùng `./build_linux.sh` tự động tải).

Khi `libs/pdfium.dll` (hoặc `libs/libpdfium.so`) có mặt lúc biên dịch, [`build.rs`](build.rs) sẽ tự nén Zlib và nhúng thẳng vào tệp thực thi (`cfg(embedded_pdfium)`), giúp file `.exe` / ELF chạy độc lập trên máy đích mà **không cần mang theo thư mục `libs/`**.

### 2. Chạy kiểm thử & Biên dịch Release

```bash
cd "V1.5 Rust"

# Chạy toàn bộ 35 unit tests
cargo test

# Chạy thử chế độ Debug
cargo run

# Biên dịch bản Release tối ưu (Windows: target/release/tron-pdf-viewer.exe)
cargo build --release
```

Trên **Linux x86_64**, có thể chạy một lệnh duy nhất:
```bash
chmod +x build_linux.sh
./build_linux.sh
# -> dist/tron-pdf-viewer-v1.5-linux-x86_64
```
