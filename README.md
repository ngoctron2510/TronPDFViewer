# Tron PDF Viewer & Editor v1.5 — Pure Rust Edition

Phiên bản viết lại **100% thuần Rust** của **Tron PDF Viewer v1.5** (không phụ thuộc Python, PyQt6, PyMuPDF hay PyHanko), kế thừa toàn bộ các hàm lõi đã kiểm chứng từ bản `V1.4` (`rust-anything`) và mở rộng đầy đủ toàn bộ giao diện & tính năng V1.5.

## Kiến trúc kỹ thuật (Cross-platform Windows & Linux)

| Thành phần | Công nghệ thuần Rust | Vai trò |
| --- | --- | --- |
| Giao diện Desktop (GUI) | `eframe` + `egui` | Đa nền tảng Windows & Linux, HiDPI, hỗ trợ bộ gõ tiếng Việt IME (Unikey / IBus / Fcitx) |
| Render PDF & Văn bản | `pdfium-render` | Render sắc nét mọi PDF phức tạp, tách từ/tọa độ, tìm kiếm, liên kết PDF & URL |
| Chỉnh sửa cấu trúc PDF | `lopdf` + `ttf-parser` + `flate2` | Chèn/Xóa/Trích xuất/Xoay/Cắt trang, đính kèm tệp, chú thích, nhúng Font TrueType Type0 CIDFont (Identity-H) cho tiếng Việt Unicode chuẩn |
| Ký số USB Token | `cryptoki` + `cms` + `x509-cert` + `der` + `sha2` | Tự động tìm DLL/`.so` (Viettel, VNPT, BKAV, Bit4id/Ban Cơ yếu), đọc chứng thư trên token, ký số CMS/PKCS#7 hiển thị ảnh chữ ký có lớp xem trước & chỉnh vị trí/tỉ lệ trước khi ký (đơn lẻ & hàng loạt `Signed_PDFs/`) |
| Xác thực chữ ký số | `signatures.rs` (`lopdf` + `cms` + `x509-cert`) | Kiểm tra toàn vẹn `ByteRange` SHA-1/256/384/512 và trình xem chi tiết chứng thư X.509 |
| In ấn hệ thống | `printing.rs` (Win32 GDI/winspool & Linux CUPS `lp`) | Chọn máy in, dải trang, chẵn/lẻ, in ngược, nhiều bản, tỷ lệ, hướng giấy (**áp dụng thật vào khổ in qua DEVMODE**, tự động Ngang/Dọc theo trang, đổi hướng giữa các trang), khổ giấy A4/A3/A5/Letter/Legal, 2 mặt, xem trước trang in khớp lệnh in |

## Tính năng đầy đủ V1.5

- **Xem & Điều hướng**: Multi-tab (màu vàng `#FFF9C4` giống V1.5), Kéo thả `.pdf`, Chế độ xem liên tục (Continuous) & Từng trang (Single), Phóng to/Thu nhỏ (`Ctrl+Cuộn chuột`, Fit Page, Fit Width, Actual Size), Tìm kiếm toàn văn bản, Toàn màn hình (`F11`/`Esc`).
- **Liên kết V1.5**: Nhấp trực tiếp liên kết nội bộ trong PDF, URL web, tệp đích, tự động nhận diện plain URL trong văn bản + menu chuột phải (*Mở liên kết*, *Sao chép địa chỉ liên kết*).
- **Chú thích & Gõ tiếng Việt trực tiếp**:
  - 18 công cụ: Hand, Select Text, Snapshot (chụp ảnh vào Clipboard), Sticky Note, Typewriter, Text Box (thanh định dạng Font/Cỡ/B/I/U/S/Căn lề/Màu chữ), Highlight, Underline, Strikeout, Line, Arrow, Rectangle, Oval, Pencil, Eraser, Stamp, Image Signature, USB Token Sign Box.
  - Hoàn tác / Làm lại (`Ctrl+Z` / `Ctrl+Y`) có giới hạn bộ nhớ (~256 MB).
  - Sao chép / Dán đối tượng chú thích (`Ctrl+C` / `Ctrl+V`): nhân bản Text, Sticky Note, Text Box, Line, Arrow, Rectangle, Oval, Pencil, Highlight và Stamp/hình ảnh — giữ nguyên nội dung, font, màu sắc và nét vẽ; có thể dán sang trang khác hoặc tài liệu khác đang mở.
  - Dán hình ảnh trực tiếp từ Clipboard (`Ctrl+V`).
- **Thao tác trang & Tài liệu**: Chèn trang từ file khác, Chèn trang trắng (A4/Letter/A3/Legal/A5), Trích xuất trang, Xóa trang, Xoay trang, Cắt lề (Crop), Đính kèm tệp, Trích xuất văn bản (OCR/Text Extractor chạy nền), Thuộc tính tài liệu.
- **Chữ ký số & An toàn V1.5**: Cảnh báo xác nhận khi lưu PDF đã ký số (*Vẫn lưu / Lưu bản sao khác / Hủy*), Xem danh sách chữ ký & chứng thư số X.509, Ký số bằng USB Token PKCS#11: kéo khung chỉ để **xác định vị trí**, ảnh chữ ký giữ đúng tỉ lệ thật và hiện lớp **xem trước** cho phép kéo chỉnh vị trí, dịch bằng phím mũi tên và chỉnh tỉ lệ trước khi ký. Chế độ **tìm theo văn bản mốc** (một hoặc tất cả vị trí khớp) cũng hiện xem trước tại mọi vị trí mốc và cho phép kéo để chỉnh **offset** chung trước khi ký; hỗ trợ ký hàng loạt. Công cụ **Ký số -> Thêm chữ ký** luôn giữ đúng kích thước/tỉ lệ ảnh gốc (không kéo giãn theo khung): khung kéo chỉ xác định vị trí, **100 % = kích thước gốc của ảnh (1 px = 1 pt)**, có thanh trượt tỉ lệ và nút **100 %** trước khi chèn.

## Cài đặt thư viện PDFium (`pdfium.dll` / `libpdfium.so`)

`pdfium-render` nạp động thư viện PDFium ở thời điểm chạy từ một trong các vị trí:
1. Cùng thư mục với file thực thi (`tron-pdf-viewer.exe` hoặc `tron-pdf-viewer`)
2. Thư mục `libs/` cạnh file thực thi hoặc thư mục làm việc hiện tại
3. Biến môi trường `PDFIUM_DYNAMIC_LIB_PATH`

Tải bản dựng sẵn miễn phí từ [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases):
- **Windows x64**: tải `pdfium-win-x64.tgz` -> giải nén `bin/pdfium.dll` vào `V1.5-rust/libs/pdfium.dll` (và cạnh `.exe` khi đóng gói).
- **Linux x64**: tải `pdfium-linux-x64.tgz` -> giải nén `lib/libpdfium.so` vào `V1.5-rust/libs/libpdfium.so` (và cạnh binary khi đóng gói).

## Biên dịch & Chạy thử

```bash
cd V1.5-rust

# Chạy toàn bộ unit tests
cargo test

# Chạy bản Debug
cargo run

# Biên dịch bản Release tối ưu (Windows: target/release/tron-pdf-viewer.exe, Linux: target/release/tron-pdf-viewer)
cargo build --release
```
