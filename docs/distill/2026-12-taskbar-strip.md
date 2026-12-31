# Báo cáo chắt lọc: tìm dự án mã nguồn mở tương tự, chắt lọc tính năng hay hơn để cải tiến BarStack; trọng tâm: nằm trong taskbar mà không ghim, không bẩn Alt+Tab

## Nên làm ngay

### Đặt dải cụm làm cửa sổ con của taskbar
Cụm nằm ngay trong taskbar, không cần ghim, không vào Alt+Tab, tự ẩn cùng taskbar
- Quyết định: `PORT` | Công sức: `M` | Rủi ro: `medium` | Mục tiêu: G1, G3, G4, C2
- Cơ chế: Tạo cửa sổ WS_EX_LAYERED|TOOLWINDOW|NOACTIVATE, đổi sang WS_CHILD rồi SetParent vào Shell_TrayWnd; không chèn mã vào Explorer.
- Bằng chứng: `mgvs__winstats@1ced8b0:src/taskbar.rs:319`, `mgvs__winstats@1ced8b0:src/main.rs:500`

### Tự gắn lại khi Explorer khởi động lại
Taskbar có bị khởi động lại thì các cụm vẫn tự quay về
- Quyết định: `PORT` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: V4
- Cơ chế: Nghe thông điệp TaskbarCreated, bỏ cửa sổ cũ và gắn vào taskbar mới.
- Bằng chứng: `mgvs__winstats@1ced8b0:src/main.rs:1402`

### Bấm vào cụm không làm taskbar cướp focus
Bấm một lần là ăn, không bị taskbar nuốt mất cú bấm
- Quyết định: `PORT` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: G1, V3
- Cơ chế: Trả lời WM_MOUSEACTIVATE bằng MA_NOACTIVATE để Explorer không kích hoạt taskbar.
- Bằng chứng: `mgvs__winstats@1ced8b0:src/main.rs:1421`

### Không đủ chỗ thì thu lại, không đè lên icon khác
Mở nhiều cửa sổ tới đâu cũng không bị chồng icon
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: V3, G1
- Cơ chế: Tính khoảng trống trước khi đặt; thiếu chỗ thì trả về None và ẩn dải.
- Bằng chứng: `mgvs__winstats@1ced8b0:src/taskbar.rs:233`

### Chặn các thông điệp từng làm treo cả taskbar
Công cụ khác quét taskbar cũng không làm đơ máy vì BarStack
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: V3
- Cơ chế: Cửa sổ con tự trả lời ngay WM_GETOBJECT, WM_WINDOWPOSCHANGING, WM_NCCALCSIZE, IME...; việc chậm chạy ở luồng khác.
- Bằng chứng: `unchihugo__FluentFlyout@380e37f:FluentFlyoutWPF/Windows/TaskbarWindow.xaml.cs:123`, `unchihugo__FluentFlyout@380e37f:FluentFlyoutWPF/Windows/TaskbarWindow.xaml.cs:129`

### Giữ dải nằm trên lớp nền của taskbar
Dải không bị biến mất bí ẩn sau khi Explorer khởi động lại
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: V4, G1
- Cơ chế: Lớp XAML của taskbar phủ kín thanh; mỗi lần đặt vị trí phải gọi SetWindowPos với HWND_TOP và không kèm SWP_NOZORDER.
- Bằng chứng: `unchihugo__FluentFlyout@380e37f:FluentFlyoutWPF/Windows/TaskbarWindow.xaml.cs:522`

### Bám sát nút Start bằng cửa sổ con "Start" của taskbar
Dải nằm ngay cạnh Start và đi theo khi taskbar giãn ra
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: G1, V1, V4
- Cơ chế: Lấy khung của cửa sổ con lớp "Start" trong Shell_TrayWnd; khung này luôn khớp nút Start thật kể cả ở Win11 (đã kiểm chứng trên máy này: 816-861).
- Bằng chứng: `zhongyang219__TrafficMonitor@930f175:TrafficMonitor/Win11TaskbarDlg.cpp:92`, `zhongyang219__TrafficMonitor@930f175:TrafficMonitor/Win11TaskbarDlg.cpp:55`

### Chừa chỗ cho nút Thời tiết/Widgets
Dải không đè lên nút thời tiết ở góc trái
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: V3, G1
- Cơ chế: Kiểm tra nút Widgets có hiện không và chừa một khoảng.
- Bằng chứng: `zhongyang219__TrafficMonitor@930f175:TrafficMonitor/Win11TaskbarDlg.cpp:43`

## Nên cân nhắc

### Kéo thả được cả ứng dụng từ menu Start
Kéo app từ Start hay Explorer thả thẳng vào cụm, có hình mờ đi theo chuột
- Quyết định: `PORT` | Công sức: `M` | Rủi ro: `low` | Mục tiêu: G2
- Cơ chế: Dùng IDropTarget của Windows thay cho WM_DROPFILES, đọc tên shell nên nhận cả app Store.
- Bằng chứng: `cristiancastineiras__AppStack@5cf0c7e:src/win/drop_target.rs:102`, `cristiancastineiras__AppStack@5cf0c7e:src/win/drop_target.rs:109`

### Mở tất cả trong cụm
Một lệnh mở cả bộ app cho một việc, agent cũng gọi được
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: G1, G3
- Cơ chế: Mở lần lượt theo thứ tự trên màn hình.
- Bằng chứng: `cristiancastineiras__AppStack@5cf0c7e:src/win/app.rs:1240`

### Rê chuột là mở
Không cần bấm, rê vào cụm một lát là popup hiện
- Quyết định: `ADAPT_IDEA` | Công sức: `S` | Rủi ro: `low` | Mục tiêu: G1, V2
- Cơ chế: AppStack hẹn giờ 100 ms dò con trỏ; ta có cửa sổ riêng nên nhận sự kiện rê chuột miễn phí.
- Bằng chứng: `cristiancastineiras__AppStack@5cf0c7e:src/model.rs:56`, `cristiancastineiras__AppStack@5cf0c7e:src/win/app.rs:2215`

### Chấm báo ứng dụng đang chạy, bấm là chuyển tới cửa sổ đó
Biết app nào đang mở và bấm là quay lại đúng cửa sổ, thay vì mở thêm bản mới
- Quyết định: `ADAPT_IDEA` | Công sức: `M` | Rủi ro: `medium` | Mục tiêu: G1, G4
- Cơ chế: Khi popup mở, quét các cửa sổ đang hiện, khớp theo đường dẫn exe hoặc AUMID; có thì đưa cửa sổ đó lên trước.
- Bằng chứng: `iandiv__AppGroup@4c441bd:RunningIndicator.Extension/RunningIndicatorExtension.cs:166`, `iandiv__AppGroup@4c441bd:RunningIndicator.Extension/RunningIndicatorExtension.cs:208`

## Không nên

- Tám kiểu giao diện và trình chỉnh kiểu — Thêm nhiều cài đặt nhưng không giúp mở app nhanh hơn; app đã tự theo màu sáng/tối của Windows.
- Hệ thống tiện ích mở rộng — Nặng và phức tạp so với một app nhỏ; tính năng cần thì làm thẳng vào app.
- Dò vị trí mỗi 0,5 giây — Tốn CPU liên tục và phản ứng chậm nửa giây. Ta nghe sự kiện di chuyển của nút Start nên không cần dò.

## Lỗ hổng phát hiện

_(Không có)_

## Nguồn

- `mgvs__winstats@1ced8b0` | Giấy phép: MIT (permissive) | Lịch sử: full | Nhánh: main
- `unchihugo__FluentFlyout@380e37f` | Giấy phép: AGPL-3.0 (copyleft) | Lịch sử: full | Nhánh: master
- `cristiancastineiras__AppStack@5cf0c7e` | Giấy phép: MIT (permissive) | Lịch sử: full | Nhánh: main
- `iandiv__AppGroup@4c441bd` | Giấy phép: MIT (permissive) | Lịch sử: full | Nhánh: master
- `zhongyang219__TrafficMonitor@930f175` | Giấy phép: unknown (unknown) | Lịch sử: full | Nhánh: master

## Bị loại tự động

_(Không có)_
