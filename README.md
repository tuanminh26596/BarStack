# BarStack

Gộp icon trên taskbar Windows 11 thành cụm. Bấm vào cụm thì popup bật lên, bấm icon thì mở ứng dụng.

## Cài đặt

```
cargo install --path .
barstack setup        # khởi động cùng Windows + lối tắt trong Start
```

Cập nhật: `barstack stop`, chạy lại `cargo install --path .`, rồi `barstack start`.

## Dùng

- **Trên taskbar:** các cụm nằm ngay cạnh nút Start, không cần ghim, không vào Alt+Tab. Bấm để mở, kéo để đổi thứ tự,
  chuột phải để mở tất cả, sắp xếp, bật "Rê chuột là mở" hoặc thoát. Thả tệp, app từ menu Start hay link web lên một cụm
  để thêm vào. Hết chỗ thì các cụm cuối gom vào nút "…", bấm vào để chọn.
- **Trong popup:** vạch màu trên icon nghĩa là app đang mở, bấm vào sẽ chuyển tới cửa sổ đó (Shift + bấm hoặc bấm chuột
  giữa để mở thêm). Kéo để đổi chỗ, chuột phải để đổi tên / đổi icon / chuyển cụm / bỏ ra, `+` để thêm, mũi tên + Enter
  để mở bằng bàn phím, Esc để đóng.
- **Cửa sổ quản lý** (nút bốn ô ở góc popup, hoặc `barstack manage`): thấy mọi cụm, kéo icon từ cụm này sang cụm khác.
- **Agent và script** dùng CLI `barstack` (`barstack --help`). Hướng dẫn cho agent: [skill/SKILL.md](skill/SKILL.md).

Cấu hình: `%APPDATA%\BarStack\config.json`, sửa tay cũng được, app tự cập nhật. Bản trước đó là `config.json.bak`.

## Cho người sửa mã

| Tệp | Việc |
|---|---|
| `src/store.rs` | Cấu hình, khoá tệp, mọi thao tác thêm/chuyển/xoá |
| `src/strip.rs` | Các nút cụm nằm trong taskbar (luồng riêng) |
| `src/app.rs` | Popup, cửa sổ quản lý, sự kiện |
| `src/view.rs` | Bố cục (thuần, có test) và vẽ |
| `src/gfx.rs` | Direct2D + DirectComposition |
| `src/worker.rs` | Đọc icon, vẽ icon cụm ở luồng phụ |
| `src/running.rs`, `src/drop.rs` | App nào đang mở; kéo thả từ ngoài vào |
| `src/shell.rs`, `src/icons.rs` | Shortcut, mở ứng dụng, ảnh icon |
| `src/bin/` | `barstack` (CLI), `barstackw` (app) |

`cargo test` chạy mọi test, gồm cả app thật trên một desktop ẩn có taskbar giả (`tests/desktop.rs`): không hiện gì lên màn hình, không cướp
focus hay chuột. Hãy thử giao diện theo cách này thay vì mở app trên desktop đang dùng.

`BARSTACK_HOME=<thư mục>` chạy một bản tách biệt để thử. `cargo run --release --example dev -- shot <thư mục>` xuất giao
diện ra PNG, `-- bench warp` đo tốc độ và RAM.

## Giấy phép

[MIT](LICENSE)
