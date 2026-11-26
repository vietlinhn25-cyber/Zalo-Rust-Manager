# Zalo-Rust — Quản lý nhiều tài khoản Zalo (Rust)

Ứng dụng desktop Windows chạy **không giới hạn số tài khoản Zalo PC, mỗi tài khoản cô lập hoàn toàn**, đồng thời đặt cửa sổ Win32 thật của từng Zalo ngay cạnh một thanh điều khiển mang phong cách Zalo, xây dựng bằng `eframe` / `egui`.

## Tổng quan nhanh

```mermaid
flowchart LR
    A[Zalo-Rust<br/>thanh điều khiển] --> B[Tài khoản A<br/>thư mục dữ liệu riêng]
    A --> C[Tài khoản B<br/>thư mục dữ liệu riêng]
    A --> D[Tài khoản C<br/>thư mục dữ liệu riêng]
    B --> E[Zalo.exe<br/>cửa sổ riêng]
    C --> F[Zalo.exe<br/>cửa sổ riêng]
    D --> G[Zalo.exe<br/>cửa sổ riêng]
```

| Muốn làm gì | Dùng gì |
| --- | --- |
| Mở nhiều tài khoản cùng lúc | Nút **Mở** trên thẻ từng tài khoản |
| Mở đúng một tài khoản bằng một cú nhấp đôi | **Tạo shortcut** ra Desktop |
| Tự mở tài khoản sau khi đăng nhập Windows | Ô **Tự mở khi khởi động Windows** |
| Tránh vòng lặp "Yêu cầu cập nhật ứng dụng" trên máy dùng Deep Freeze | Zalo lưu trong `_App` cùng ổ với dữ liệu |
| Đóng Manager mà vẫn giữ Zalo chạy | Mặc định đã như vậy |
| Xem nhật ký kỹ thuật | Tick **Hiện nhật ký chi tiết** |

## Cam kết an toàn (được ép buộc ngay trong mã nguồn)

| Quy tắc | Trạng thái |
| --- | --- |
| Không xóa tệp/thư mục ở bất kỳ đâu | `remove_file` / `remove_dir*` không bao giờ được gọi |
| Không dùng junction hay symlink | Chỉ dùng `create_dir_all` (thư mục thường) |
| Không có nút "xóa profile" | Giao diện chỉ có **"Mở thư mục"** (mở Explorer) |
| Không cố định thư mục lưu trữ | Người dùng chọn thư mục bất kỳ trên ổ đĩa bất kỳ |
| Kiểm soát đường dẫn chặt chẽ | Tên tài khoản khớp `[a-zA-Z0-9_-]{1,40}` |
| Không phụ thuộc C/C++ | Cấu hình thuần JSON; không `rusqlite`, không thư viện native |
| Không cần quyền admin | Mọi thao tác chạy dưới token của người dùng hiện tại |

### Ngoại lệ duy nhất được ghi nhận

Chỉ có **một** chỗ gỡ bỏ thứ đã tồn tại, và thứ đó không phải tệp:

- `Tự mở khi khởi động Windows` đăng ký Manager tại
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ZaloRust`.
- Khi tài khoản **cuối cùng** bị bỏ tick, tính năng không còn việc gì để làm, nên **chỉ giá trị riêng** `ZaloRust` bị xóa khỏi khóa đó.

Không có giá trị nào khác trong khóa này hay ở bất kỳ nơi nào của registry bị ghi, di chuyển hoặc xóa; bản thân khóa được giữ nguyên. Không tệp nào bị xóa, và các thư mục tài khoản trong thư mục lưu trữ không bao giờ bị gỡ.

## Tham số dòng lệnh (CLI)

Dòng lệnh nhỏ gọn, được kiểm tra nghiêm ngặt. Mục đích: để shortcut ngoài Desktop hoặc mục `Run` của Windows mở đúng một tài khoản.

| Tham số | Ý nghĩa |
| --- | --- |
| `--launch <account>` | Mở đúng tài khoản này. Tên phải qua cùng danh sách cho phép như giao diện (`[a-zA-Z0-9_-]{1,40}`). Nếu một Manager đang chạy sẵn, yêu cầu được chuyển tiếp cho Manager đó. |
| `--autostart` | Mở mọi tài khoản đã tick ô `Tự mở khi khởi động Windows`. Dùng cho mục `Run`. |
| `--minimized` | Chỉ hợp lệ khi đi kèm `--autostart`. Thu nhỏ Manager sau khi mọi tài khoản đã được mở (hoặc sau khi lỗi đã được báo). |

Tham số lạ, thiếu giá trị của tham số, hoặc tên tài khoản không hợp lệ đều hiện thông báo lỗi tiếng Việt rồi thoát, **không tạo bất kỳ tệp hay thư mục nào**.

## Tính năng

- **Thư mục lưu trữ tùy chọn** — chọn bằng hộp thoại thư mục của Windows, ghi nhớ trong `%LOCALAPPDATA%\Zalo-Rust\config.json`.
- **Tự dò `Zalo.exe` chính thức** — chọn `Zalo.exe` lớn nhất trong cây `%LOCALAPPDATA%\Programs\Zalo` thật (bỏ qua launcher ngoài cùng nên tự cập nhật vẫn hoạt động). Có thể đặt đường dẫn tùy chỉnh thủ công.
- **Cô lập dữ liệu hoàn toàn** cho từng tài khoản bằng `--user-data-dir`, cộng với việc chuyển hướng `USERPROFILE` / `APPDATA` / `LOCALAPPDATA`, tất cả trỏ vào `<storage_root>\<n>`.
- **Không đổi cửa sổ cha** — mọi cửa sổ `Zalo.exe` vẫn là cửa sổ top-level bình thường của Windows: **không `SetParent`, không bóc viền cửa sổ**, nên Thu nhỏ / Phóng to / đổi kích thước và hệ thống Snap gốc đều dùng bình thường. Cửa sổ của Zalo-Rust là cửa sổ desktop chuẩn, không bị di chuyển hay đổi kích thước.
- **Mỗi lần chuyển tài khoản chỉ một lệnh `SetWindowPos`** — chọn tài khoản là mở (nếu cần) và đưa cửa sổ lên trước. Không có thao tác di chuyển theo từng khung hình, nên không giật hình và không có ghép nối thông điệp giữa các tiến trình.
- **Avatar** — tự dò avatar Zalo đã cache trong từng profile, hoặc chọn ảnh tùy ý. Giải mã một lần thành texture egui và vẽ trên thẻ tài khoản (không giải mã lại mỗi khung hình). Chỉ đọc, không ghi.
- **Lọc thư mục thông minh** — các thư mục nội bộ (`Data`, `Local`, `Roaming`, `TaiLieu`, `ZaloData`, `AppData`, `Downloads`, `Documents`, `_App`) bị bỏ qua khi quét thư mục lưu trữ.
- **Giao diện phong cách Zalo** — thanh công cụ xanh, phông chữ tiếng Việt của hệ thống, mỗi tài khoản một thẻ (avatar, huy hiệu trạng thái, nút điều khiển).
- **Tạo shortcut (shortcut Desktop cho từng tài khoản)** — ghi `Zalo - <alias hoặc tên>.lnk` ra Desktop thật. Shortcut chạy Manager với `--launch <account>`, nên nhấp đôi là mở **đúng tài khoản đó**. Shortcut được đọc lại để kiểm chứng sau khi ghi; nếu lỗi sẽ báo rõ, không để lại một liên kết im lặng không làm gì.
- **Tự mở khi khởi động Windows (autostart theo từng tài khoản)** — tick ô ở những tài khoản cần tự lên sau khi đăng nhập. Đúng các tài khoản đã tick được mở lần lượt, cách nhau vài giây. Cửa sổ chỉ thu nhỏ sau khi mọi tài khoản đã mở xong; nếu có tài khoản lỗi, cửa sổ vẫn hiện để thấy được vấn đề.
- **Zalo trên ổ lưu trữ (`_App`)** — cài, chọn và quay lui các bản Zalo PC chính thức ngay trên cùng ổ với dữ liệu tài khoản, nên Deep Freeze khôi phục ổ `C:` cũng không làm kẹt trong vòng lặp "Yêu cầu cập nhật ứng dụng" của Zalo. Xem [Giữ Zalo trên ổ đĩa lưu trữ](#giữ-zalo-trên-ổ-đĩa-lưu-trữ).
- **Thẻ luôn báo đúng trạng thái khởi chạy** — huy hiệu trạng thái đi theo một máy trạng thái thật (`Đang khởi động` → `Đang chạy` / `Đã thoát` / `Đang chạy nhưng chưa thấy cửa sổ`). Lần chạy bị chết sẽ hiện **mã thoát và những dòng log cuối của Zalo**; cây tiến trình còn sống nhưng không có cửa sổ (sau 30 giây) sẽ có nút **"Hiện cửa sổ"** (tìm cửa sổ kể cả khi bị ẩn, thu nhỏ hoặc nằm ngoài màn hình, rồi đưa về màn hình chính) và **"Dừng"**. Nút **"Xong"** xác nhận một lần thoát thật để thẻ về `Đã dừng`. Nhờ vậy thẻ không còn kẹt mãi ở trạng thái vàng "Đang khởi động". Xem [Nhật ký khởi chạy và các trạng thái](#nhật-ký-khởi-chạy-và-các-trạng-thái).
- **Nhật ký khởi chạy đọc được thật sự** — mỗi lần chạy ghi thêm một khối vào `zalo-launch.log` (cạnh tệp cấu hình, hoặc cạnh tệp exe ở chế độ portable) gồm đường dẫn `Zalo.exe` chính xác, các tham số, ba biến môi trường chuyển hướng và PID; mỗi sự kiện kết thúc có thêm một khối kết quả với lý do và mã thoát. Tệp được xoay vòng bằng cách **đổi tên** thành `.1`, `.2`, … khi vượt 256 KB — không có gì bị xóa.
- **Kiểm tra bản cài đầy đủ** — trước khi chạy, bản được quản lý được kiểm tra xem có đủ runtime Electron không (`icudtl.dat`, `resources.pak`, các tệp `*.dll`, `locales\`, `resources\app.asar`, …). Bản bị xóa dở sẽ **bị từ chối kèm lý do rõ ràng** (và được đổi tên sang bên) thay vì chạy rồi chết không có cửa sổ; cùng phép kiểm tra này cũng chặn đường tắt "đã là bản mới nhất".
- **Phát hiện Zalo thoát từ bên ngoài** — giao diện giữ một nhịp kiểm tra nhẹ khi còn tài khoản đang được theo dõi, nên đóng Zalo (hoặc Zalo bị crash) sẽ chuyển thẻ sang `Đã thoát` trong khoảng một giây, kèm mã thoát.
- **Zalo sống lâu hơn Manager** — tài khoản được khởi chạy **tách hoàn toàn** (nhóm tiến trình riêng, không pipe, không giữ handle nào có thể kill). Đóng Zalo-Rust thì Zalo vẫn chạy; mở lại sẽ **nhận diện lại** các tiến trình còn sống qua `--user-data-dir` và hiện `Đang chạy` — không mở trùng. **"Dừng"** vẫn chỉ kết thúc cây tiến trình của đúng một tài khoản. Một tùy chọn duy nhất, **"Đóng Zalo khi thoát Manager"**, đưa lại hành vi "thoát là đóng hết". Xem [Đóng Manager và Zalo](#đóng-manager-và-zalo).
- **Bảng thông tin gọn, dễ đọc** — bảng Zalo mặc định gọn; mọi chi tiết kỹ thuật (exe, tham số, biến môi trường, PID, dòng log) chỉ hiện khi tick **"Hiện nhật ký chi tiết"**. Nhật ký ghi **chuyển trạng thái**, không ghi theo mỗi lần thăm dò, và gộp các dòng giống nhau liên tiếp thành một dòng có bộ đếm `(xN)`.

## Giữ Zalo trên ổ đĩa lưu trữ

### Vấn đề cần giải quyết

Deep Freeze (và mọi cơ chế khôi phục khi khởi động lại) **trả ổ `C:` về trạng thái cũ sau mỗi lần khởi động lại**. Zalo PC cài trên `C:` mất tệp chương trình sau mỗi lần reboot, và lần chạy kế tiếp hiện *"Yêu cầu cập nhật ứng dụng"* — một vòng lặp không thoát ra được. Cách giải: đặt **phần ứng dụng** Zalo trên cùng ổ bền vững với dữ liệu tài khoản, và cập nhật ngay từ Manager.

### Cái gì nằm ở đâu

Mọi thứ do Manager quản lý đều nằm trong **thư mục lưu trữ** (thư mục đã chọn, ví dụ `D:\Zalo_Data`):

```
<storage root>\
  _App\                          <- Zalo được quản lý, không bao giờ bị quét như một tài khoản
    Zalo-<version>\              <- mỗi phiên bản đã cài một thư mục
      Zalo.exe                   <- launcher ngoài cùng (nhỏ)
      Zalo-<version>\Zalo.exe    <- file Zalo thật (~240 MB)
      resources\  locales\  plugins\  ...  (phần còn lại của bản cài)
    _downloads\                  <- ZaloSetup-x64-<version>.exe (giữ vĩnh viễn)
    _staging\<timestamp>\        <- vùng làm việc trong lúc cài
    _failed_<timestamp>\         <- bản cài không qua kiểm tra (được giữ lại)
  <thư mục tài khoản>            <- dữ liệu tài khoản, cập nhật không bao giờ đụng tới
```

`_App` nằm trong danh sách bỏ qua nội bộ, nên **không bao giờ** bị nhầm với thư mục tài khoản. Thư mục profile của từng tài khoản không bị đụng tới khi cập nhật.

### Luồng cập nhật

```mermaid
flowchart TD
    A[1. HEAD lấy phiên bản mới nhất] --> B[2. Kiểm tra dung lượng trống<br/>tải ZaloSetup về _downloads]
    B --> C[3. Xác minh chữ ký Authenticode<br/>publisher = VNG GROUP JSC]
    C --> D[4. Cài im lặng vào _staging]
    D --> E[5. Smoke test: chạy thử profile tạm]
    E --> F{Đạt hết?}
    F -- Có --> G[6. Đổi tên staging thành Zalo-version<br/>phiên bản mới được dùng để chạy]
    F -- Không --> H[Đổi tên thành _failed_timestamp<br/>giữ nguyên phiên bản cũ]
```

1. Hỏi máy chủ chính thức về bản x64 mới nhất bằng đúng một request `HEAD` tới `https://zalo.me/download/zalo-pc?client_type=windows&os_version=10.0&arch=x64`. Phiên bản được đọc từ tên tệp trong redirect — **không cần tải 240 MB chỉ để biết phiên bản**.
2. Kiểm tra dung lượng trống trên ổ lưu trữ (cần kích thước bộ cài × 3, giao diện có ghi rõ) và tải `ZaloSetup-x64-<version>.exe` vào `_App\_downloads`, ghi dần vào tệp `.part` rồi đổi tên khi tải xong.
3. Xác minh **chữ ký Authenticode** và yêu cầu publisher là `VNG GROUP JSC`. Chữ ký sai hoặc thiếu bị từ chối ngay.
4. Chạy bộ cài **im lặng** (`/S /D=<staging>`) với `TEMP`, `TMP`, `LOCALAPPDATA`, `APPDATA` và `USERPROFILE` được chuyển hướng vào vùng nháp của staging, để các thao tác ghi phụ của bộ cài đều rơi vào ổ lưu trữ.
5. **Smoke test** bản `Zalo.exe` vừa cài bằng một profile dùng một lần: cây tiến trình phải lên được và hiện cửa sổ thật (hộp thoại lỗi coi là trượt). Chỉ những tiến trình do chính bước này khởi chạy mới bị kết thúc.
6. Chỉ khi mọi kiểm tra đều đạt, thư mục staging mới được đổi tên thành `Zalo-<version>` và phiên bản đó trở thành bản được dùng để chạy. Nếu bất kỳ bước nào lỗi, thư mục mới được đổi tên thành `_failed_<timestamp>` và phiên bản trước vẫn được giữ.

Luôn có thể quay lại bản cũ: danh sách thả xuống **"Phiên bản Zalo"** liệt kê mọi phiên bản đã cài, chọn bản nào thì bản đó được dùng để chạy.

### Kiểm tra tự động trước mỗi lần chạy

Mọi đường mở tài khoản — nút **"Mở"**, shortcut `--launch`, autostart, và yêu cầu chuyển tiếp qua pipe — đều chạy **kiểm tra trước (pre-flight)** để tài khoản luôn mở trên bản mới:

1. Xác định tệp thực thi *sẽ* được dùng (bản được quản lý, hoặc đường dẫn tùy chỉnh).
2. Đọc phiên bản **thật** của nó (`FileVersion` của `Zalo.exe` Electron lồng bên trong, hoặc tên thư mục `Zalo-<version>`).
3. Hỏi máy chủ chính thức phiên bản mới nhất — request `HEAD`, cache trong một giờ. Nếu mất mạng mà đã có đáp án trong cache thì dùng cache.

Sau đó rơi vào một trong các trường hợp:

| Tình huống | Kết quả |
| --- | --- |
| **Đã mới nhất** | Mở ngay. |
| **Cũ (hoặc chưa có bản nào được quản lý)** | Tự chạy cập nhật đầy đủ (tải → xác minh → cài → smoke → nâng cấp như trên), hiện lớp phủ *"Đang cập nhật Zalo lên &lt;version&gt;…"* kèm nút **"Hủy cập nhật"**, rồi mở tài khoản trên bản mới. |
| **Cập nhật thất bại (offline, chữ ký sai, lỗi cài…)** | Chặn lần mở *đó* kèm lý do tiếng Việt rõ ràng và nút **"Thử lại"**. Phương án dự phòng **"Mở bằng bản hiện có"** chỉ xuất hiện khi bản hiện có *không* bị biết là đã cũ. |

Công tắc điều khiển là trường cấu hình **`auto_update_on_outdated`** (mặc định **`true`**). Đặt `false` thì lần mở với bản cũ sẽ **bị chặn** kèm chỉ dẫn tới nút **"Cập nhật Zalo"** thủ công thay vì cập nhật âm thầm. Các nút "Kiểm tra" / "Cập nhật Zalo" thủ công và danh sách phiên bản vẫn dùng được.

Khi **không xác định được** phiên bản mới nhất (offline, không có cache), lần mở với bản đã là cao nhất trong số đã cài sẽ không bao giờ bị chặn — chỉ chặn khi *không có* phiên bản dùng được nào, hoặc bản được chọn đã biết là cũ.

### `Zalo.exe` tùy chỉnh cũ hơn bản chính thức mới nhất

Nếu đường dẫn `Zalo.exe` tự chọn **cũ hơn hẳn** bản chính thức mới nhất thì bản đó **không** được chạy. Đường dẫn đã lưu vẫn được giữ, hệ thống lùi về bản được quản lý mới nhất và hiện một thông báo (toast) một lần để giải thích. Đường dẫn tùy chỉnh **bằng hoặc mới hơn** bản mới nhất được dùng nguyên trạng. Thư mục `D:\Zalo` cũ (ví dụ `24.10.1`) không bao giờ được tự động chọn.

### Lưới an toàn phản ứng (lời nhắc cập nhật của chính Zalo)

Ngay cả sau khi chạy, tiến trình Zalo mới vẫn được theo dõi trong khoảng 20 giây. Nếu Zalo tự hiện lời nhắc *"Yêu cầu cập nhật ứng dụng"*, **chỉ** phiên bản đang theo dõi đó bị dừng, cập nhật được chạy, và đúng tài khoản đó được mở lại **một lần**. Nếu lời nhắc xuất hiện lần nữa thì lần mở thất bại kèm lý do rõ ràng. Nút *"Tải bản mới"* của Zalo **không bao giờ** được bấm hộ, và trình cập nhật riêng của Zalo không bao giờ được cho chạy.

> **Nói thật về việc phát hiện.** Cửa sổ Zalo thật là Electron (`Chrome_WidgetWin_1`); nội dung web bên trong **không** lộ ra cho UI Automation trên desktop thường, và tiêu đề cửa sổ chỉ là `"Zalo"`. Vì vậy việc phát hiện đi theo nhiều lớp: tín hiệu **chính** là **log gốc của Zalo** (`<account>\AppData\Roaming\ZaloData\log.log` / `startup.log`), đọc như một tệp thường; so khớp chữ trên cửa sổ/điều khiển chỉ là phương án phụ. Xem `UPDATE_REPORT.md` để biết các số đo và một cụm từ vẫn *chưa được xác minh*.

### Nhật ký khởi chạy và các trạng thái

Mọi lần khởi chạy đều được ghi lại, và thẻ hiển thị trạng thái thật thay vì đoán.

**Các trạng thái.**

```mermaid
flowchart LR
    S[Đang khởi động<br/>30 giây đầu] -->|có cửa sổ| R[Đang chạy]
    S -->|sau 30 giây vẫn không có cửa sổ| N[Đang chạy nhưng<br/>chưa thấy cửa sổ]
    S -->|tiến trình chết| X[Đã thoát]
    R -->|tự thoát / bị kill| X
    N -->|Hiện cửa sổ| R
    R -->|Dừng| D[Đã dừng]
    N -->|Dừng| D
    X -->|Xong| D
```

| Huy hiệu | Ý nghĩa | Có thể làm gì |
| --- | --- | --- |
| `Đang khởi động` | Tiến trình đã lên nhưng chưa có cửa sổ (30 giây đầu). | chờ |
| `Đang chạy` | Đã có cửa sổ. | `Dừng`, hoặc chuyển sang cửa sổ đó |
| `Đang chạy nhưng chưa thấy cửa sổ` | Cây tiến trình còn sống nhưng không có cửa sổ nào sau 30 giây. | **`Hiện cửa sổ`**, `Dừng` |
| `Đã thoát` | Tiến trình tự thoát (hoặc bị kill). | xem mã thoát / lý do, bấm **`Xong`** để xác nhận |

* **`Mở`** chỉ bật khi tài khoản đó không có gì đang chạy.
* **`Dừng`** kết thúc **mọi** tiến trình Zalo của tài khoản đó và đưa thẻ về `Đã dừng` — đây là dừng chủ động nên **không** bị tính là "thoát".
* **`Xong`** tắt thông báo `Đã thoát` (lần chạy đã kết thúc; thẻ về `Đã dừng`).
* **`Hiện cửa sổ`** tìm cửa sổ Zalo của tài khoản — kể cả cửa sổ bị ẩn, thu nhỏ hoặc **nằm ngoài màn hình** — khôi phục nó, và đưa về màn hình chính nếu nó không giao với màn hình nào.

**Bảng "Zalo" mặc định gọn.** Chỉ hiện tên ứng dụng, phiên bản và dung lượng, một dòng trạng thái ngắn cho mỗi tài khoản, dòng phiên bản mới nhất / "Sẵn sàng", các nút thao tác, ghi chú portable và **Đóng** — không có gì khác. Toàn bộ phần kỹ thuật (đường dẫn `Zalo.exe` đã xác định, tham số, biến môi trường chuyển hướng, PID, đường dẫn `zalo-launch.log` và các dòng gần nhất) nằm sau ô **"Hiện nhật ký chi tiết"** và chỉ được *dựng* khi ô này bật, nên khi tắt thì không có công việc chẩn đoán nào chạy theo từng khung hình. Trạng thái ô được lưu vào `config.json` (`zalo_panel_show_log`). Khi bật, khoảng 200 dòng log cuối hiện trong khung có chiều cao cố định, tự cuộn xuống cuối, kèm nút **Sao chép** và **Mở file log**. Bảng không bao giờ cao hơn cửa sổ.

**Nhật ký khởi chạy.** Mỗi lần chạy ghi thêm một khối vào `zalo-launch.log`:

* cạnh `config.json` khi chạy bình thường (`%LOCALAPPDATA%\Zalo-Rust\zalo-launch.log`), hoặc
* cạnh `zalo-manager.exe` ở chế độ portable.

Mỗi khối khởi chạy ghi **đường dẫn `Zalo.exe` chính xác**, **tham số** (ví dụ `--user-data-dir=…`), **các biến môi trường chuyển hướng** (`USERPROFILE` / `APPDATA` / `LOCALAPPDATA`) và **PID**. Khi lần chạy kết thúc, một khối kết quả được ghi thêm với lý do và mã thoát (ví dụ `Zalo đã thoát ngay sau khi chạy (mã thoát -1).`). Cùng thông tin đó — exe, tham số, PID, mã thoát và các dòng log cuối của Zalo — hiện trong bảng **"Chi tiết"** của thẻ và trên thanh trạng thái.

**Nhật ký ghi chuyển trạng thái, không ghi thăm dò.** Một dòng chỉ được ghi khi trạng thái của tài khoản thật sự đổi (`Đang khởi động → Đang chạy`, `→ Đã thoát`, một lỗi, một bước cập nhật), không bao giờ ghi theo lần làm mới định kỳ. Các dòng giống hệt nhau liên tiếp được gộp thành một mục với bộ đếm `(xN)`, và bộ đệm trong bộ nhớ của bảng có giới hạn, nên nhật ký hiển thị là tín hiệu chứ không phải nhiễu.

Tệp được xoay vòng bằng cách **đổi tên** thành `zalo-launch.log.1`, `.2`, … khi vượt 256 KB, nên lịch sử có giới hạn nhưng **không có gì bị xóa**.

> **Vì sao bản Zalo bị xóa dở bị từ chối.** Trước khi chạy, bản được quản lý được kiểm tra xem có đủ runtime Electron không (xem bên dưới). Nếu thiếu, sẽ báo rõ (và thư mục hỏng được đổi tên sang bên) thay vì chạy một thứ rồi chết không có cửa sổ.

### Kiểm tra bản cài đầy đủ

Một bản được quản lý (`_App\Zalo-<version>\…`) chỉ được coi là dùng được khi có đủ runtime Electron: `Zalo.exe`, `icudtl.dat`, `v8_context_snapshot.bin`, `resources.pak`, các DLL của Chromium, thư mục `locales\` và `resources\app.asar`. Nếu thiếu bất kỳ thứ nào — đúng tình trạng đã gặp trên máy thử, khi các tệp loader bị xóa mất **sau** một lần cài tốt — bản đó bị **từ chối** kèm lý do rõ ràng và được đổi tên sang bên (đổi tên, không xóa) trước khi thử bất cứ cách nào khác. Phép kiểm tra này cũng chặn đường tắt "đã là bản mới nhất", nên bản cài thiếu sẽ được sửa chứ không được tin tưởng.

### Giữ cấu hình qua lần khởi động lại của Deep Freeze

Với Deep Freeze, `%LOCALAPPDATA%\Zalo-Rust\config.json` trên `C:` bị xóa sạch sau mỗi lần reboot — kéo theo việc mất thông tin thư mục lưu trữ nằm ở đâu. Có hai hướng xử lý:

* **Chế độ portable (khuyến nghị).** Đặt một tệp `config.json` (hoặc tệp đánh dấu rỗng tên `zalo-rust.portable`) **cạnh `zalo-manager.exe`**. Khi có tệp này, *toàn bộ* trạng thái nằm cạnh tệp thực thi. Nút trên thanh công cụ **"Chuyển cấu hình sang cạnh ứng dụng"** sẽ sao chép cấu hình hiện tại ra cạnh exe và tạo tệp đánh dấu. Thao tác này **sao chép** — không di chuyển hay xóa.
* Nếu không, hệ thống lùi về `%LOCALAPPDATA%\Zalo-Rust\config.json`, nên các bản cài cũ vẫn chạy y như trước.

Một **cảnh báo thường trực** hiện khi đường dẫn cấu hình đang dùng hoặc chính tệp thực thi nằm trên ổ hệ thống (`C:`): dưới Deep Freeze ở trạng thái Frozen, cả hai đều mất sau reboot, nên cần để `zalo-manager.exe` **và** `config.json` trên ổ bền vững.

> Giá trị **autostart** của từng tài khoản được lưu ở `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, tức là nằm trên `C:`. Dưới Deep Freeze ở trạng thái Frozen, giá trị này mất sau mỗi lần reboot. Cần bật lại ô tick, hoặc đặt một shortcut của Manager vào thư mục Startup trên ổ bền vững.

### Phiên bản cũ và bộ cài không bao giờ bị xóa

Không có tệp hay thư mục nào bị xóa. Các phiên bản đã cài, bộ cài đã tải, và cả thư mục staging thất bại đều được giữ lại. Muốn lấy lại dung lượng thì tự xóa các thư mục `_App\Zalo-*` cũ — nút **"Mở thư mục _App"** trên thanh công cụ mở sẵn thư mục đó. Xóa thư mục không đang được dùng là an toàn; lần kiểm tra phiên bản kế tiếp chỉ đơn giản báo có bản mới hơn.

### Bộ cài ghi gì vào `C:`

Bộ cài của chính Zalo ghi hai thứ vào registry người dùng, bất kể tệp chương trình nằm ở đâu:

* một mục dưới `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall` (hiện là `Zalo <version>` trong *Apps & features*), và
* `HKCU\Software\vng.zalo.pc\ImageTools`.

Hai mục này không do Manager tạo, và cũng không thể gỡ mà không xóa dữ liệu registry — điều không được phép làm. Dưới Deep Freeze ở trạng thái Frozen chúng cũng bị xóa sau reboot; tệp chương trình trên ổ lưu trữ không bị ảnh hưởng.

**Mọi thứ còn lại đều rơi vào ổ lưu trữ.** Một lần cập nhật đầy đủ kèm kiểm tra `C:` đã xác nhận bộ cài **không** ghi tệp nào lên `C:`: `TEMP`, `TMP`, `LOCALAPPDATA`, `APPDATA` và `USERPROFILE` đều được chuyển hướng vào vùng nháp staging, nên tệp tạm nằm dưới `_App\_staging\<stamp>\tmp` (dung lượng đã dùng được ghi log). Thư mục `%LOCALAPPDATA%\Programs\Zalo` không được tạo, và tệp có sẵn `%LOCALAPPDATA%\zalo-updater\installer.exe` không bị đụng tới.

### Hai ngoại lệ registry được cho phép

Chỉ có đúng **hai** thao tác ghi registry có chủ ý, cả hai đều hẹp và được ghi chú trong mã:

1. **Giá trị autostart riêng** `HKCU\...\Run\ZaloRust` (kèm khả năng xóa *chỉ giá trị đó*). Giá trị `Zalo` của chính Zalo không bao giờ bị đụng tới.
2. **Sửa lại khóa `Uninstall` của Zalo.** Sau khi một bản cài staging được nâng cấp, bộ cài của Zalo để lại `UninstallString`, `InstallLocation` và `DisplayIcon` trỏ vào thư mục *staging* — thư mục này đã được đổi tên đi và không còn tồn tại. Chỉ **ba giá trị đó** được ghi lại thành đường dẫn cuối `_App\Zalo-<version>` — và **chỉ** khi các giá trị hiện tại đang trỏ vào trong `_App` của thư mục lưu trữ. Mọi giá trị khác trong khóa đều giữ nguyên.

Một hạn chế đã biết: `QuietUninstallString` của Zalo cũng trỏ vào thư mục staging đã mất, nhưng đặc tả chỉ cho phép sửa ba giá trị kể trên, nên giá trị này **được để nguyên** và ghi chú ở đây thay vì âm thầm thay đổi.

### Xử lý sự cố

| Triệu chứng | Cách xử lý |
| --- | --- |
| Kiểm tra phiên bản lỗi ("Không kết nối được…") | Đang offline hoặc proxy chặn `zalo.me`. Vẫn tiếp tục dùng bản đang có. |
| Tải về bị từ chối với thông báo "không nằm trong danh sách chính thức" | Redirect đi ra ngoài các miền chính thức `zalo.me` / `zadn.vn`. Thử lại; nếu vẫn bị, có thể VNG đã đổi CDN — dùng **"Dùng file ZaloSetup có sẵn"**. |
| Kiểm tra chữ ký thất bại | Tệp không được ký bởi `VNG GROUP JSC`. Tự xóa tệp `.exe` đã tải rồi thử lại, hoặc dùng tệp tải trực tiếp từ `zalo.me`. |
| "Không đủ dung lượng…" | Giải phóng dung lượng trên ổ lưu trữ; giao diện cho biết cần bao nhiêu. |
| Bộ cài đòi nâng quyền | Có báo, và như phương án cuối cùng sẽ chạy lại qua UAC. Lưu ý môi trường đã chuyển hướng có thể bị mất trong trường hợp này. |
| Zalo hiện *"Yêu cầu cập nhật ứng dụng"* | Cập nhật đã được chạy trước khi mở, và có phản ứng nếu Zalo vẫn báo. Nếu vẫn còn, dùng **"Kiểm tra"** rồi **"Cập nhật Zalo"** trong bảng Zalo, và xem log của bảng. |
| Cập nhật xong nhưng tài khoản đang chạy vẫn dùng bản cũ | Đúng như thiết kế: không bao giờ tráo tệp dưới chân một tài khoản đang chạy. Đóng rồi mở lại tài khoản đó. |
| Thẻ báo **"Đang chạy nhưng chưa thấy cửa sổ"** | Tiến trình Zalo còn sống nhưng không tạo cửa sổ sau 30 giây. Bấm **"Hiện cửa sổ"** để tìm và khôi phục (kể cả khi ẩn/ngoài màn hình), hoặc **"Dừng"** rồi cập nhật Zalo. |
| Thẻ báo **"Đã thoát"** | Zalo tự thoát ngay sau khi chạy. Mã thoát và các dòng log cuối của Zalo nằm trong **"Chi tiết"** của thẻ; xem `zalo-launch.log`. Bản được quản lý bị thiếu/xóa dở sẽ bị từ chối kèm thông báo riêng — cài lại qua **"Cập nhật Zalo"**. |
| Đóng Zalo-Rust rồi Zalo vẫn chạy | Đúng như thiết kế. Zalo được khởi chạy tách rời và không thuộc quyền sở hữu của Manager. Muốn đóng Manager thì đóng luôn Zalo, bật **"Đóng Zalo khi thoát Manager"** trong **Cài đặt**. |
| Mở lại Manager thấy tài khoản **"Đang chạy"** dù chưa bấm mở | Đúng như thiết kế. Zalo còn chạy từ phiên trước đã được nhận diện lại qua `--user-data-dir`. Dùng **"Dừng"** ở tài khoản đó để kết thúc. |
| Bảng Zalo báo nhận diện **một phần** | Không đọc được dòng lệnh của một Zalo đang chạy (đang nâng quyền hoặc được bảo vệ), nên chỉ khớp theo đường dẫn exe và nói rõ điều đó thay vì đoán. |
| Một phiên bản được quản lý bị từ chối vì không đầy đủ | Thư mục `_App\Zalo-<version>` đó thiếu các tệp runtime Electron (tình trạng Deep Freeze / xóa dở để lại). Thư mục được đổi tên sang bên; chạy **"Cập nhật Zalo"** để cài lại. |

## Đóng Manager và Zalo

Zalo được khởi chạy **tách hoàn toàn** khỏi Zalo-Rust: nhóm tiến trình riêng, không kế thừa pipe, không console, và không có handle nào từ Manager có thể làm Zalo sập. Mỗi cây tiến trình được quản lý vẫn được theo dõi bằng một **Job Object** của Windows, nhưng job này cố ý **không** có `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, nên đóng handle của job không bao giờ kết thúc được tiến trình nào.

Hệ quả ngược hẳn hành vi cũ:

> **Đóng Zalo-Rust thì Zalo vẫn chạy.** Manager là bộ khởi chạy và bộ giám sát, không phải chủ sở hữu các cuộc trò chuyện.

Khi mở lại Manager, các tiến trình Zalo đang chạy sẵn được *nhận diện lại* bằng cách khớp `--user-data-dir` của từng tài khoản, nên thẻ hiện **`Đang chạy`** ngay lập tức và không tài khoản nào bị mở hai lần. (Tài khoản ở chế độ QR được khớp qua thư mục phiên tạm mới nhất của nó.) Nếu không đọc được dòng lệnh của một tiến trình nào đó, sẽ báo nhận diện *một phần* thay vì đoán.

**"Dừng"** ở một tài khoản vẫn kết thúc đúng toàn bộ cây tiến trình của tài khoản đó — và không gì khác. Các tài khoản còn lại tiếp tục chạy.

```mermaid
flowchart LR
    A[Đóng Zalo-Rust] --> B{Đóng Zalo khi thoát Manager?}
    B -- Tắt - mặc định --> C[Zalo vẫn chạy<br/>mở lại sẽ nhận diện lại]
    B -- Bật --> D[Zalo do Manager khởi chạy<br/>bị đóng theo]
```

### "Đóng Zalo khi thoát Manager"

Nếu *muốn* đóng Zalo khi Manager thoát, bật **"Đóng Zalo khi thoát Manager"** trong **Cài đặt**. Tùy chọn này **mặc định tắt**, và là thiết lập duy nhất khiến Zalo bị kết thúc khi thoát. Lựa chọn được lưu vào `config.json` (`close_zalo_on_exit`).

### Quyền nâng cao (Elevation)

Các `Zalo.exe` được quản lý kế thừa mức quyền của Manager. Nếu Zalo-Rust được chạy bằng Administrator, mọi cửa sổ Zalo mở ra cũng ở mức quyền cao. Dùng hằng ngày nên chạy bình thường. Kênh single-instance được bảo vệ bằng descriptor theo từng người dùng, nên một shortcut chạy ở quyền thường vẫn liên lạc được với Manager đang chạy ở quyền cao của cùng người dùng đó — và không tài khoản nào khác trên máy liên lạc được với nó.

## Build

```powershell
# một lần: bộ công cụ Rust
winget install Rustlang.Rustup

# file release + bộ cài độc lập (tự cài Inno Setup 6 nếu thiếu)
.\build_installer.ps1
```

Build cần một linker và một trình biên dịch resource, cả hai do cùng bộ công cụ cung cấp:

- **MSVC** (khuyến nghị): `rustup default stable-x86_64-pc-windows-msvc` cùng Visual Studio Build Tools với workload C++. `rc.exe` đến từ Windows SDK.
- **GNU**: bộ `mingw-w64` binutils đầy đủ. Bộ công cụ Rust tự chứa mà `dlltool`/`windres` đi kèm không đầy đủ thì không link được, nên cần cài đầy đủ.

Kết quả:

- `target\release\zalo-manager.exe` — ứng dụng
- `dist\Zalo-Rust-Setup.exe` — bộ cài độc lập

## Cấu trúc mã nguồn

```
src/
  main.rs          điểm vào, phân tích CLI, chuyển tiếp single-instance, icon
  cli.rs           bộ phân tích dòng lệnh chặt chẽ (+ test)
  config.rs        cấu hình JSON (tài khoản, thư mục lưu trữ, autostart, Zalo được quản lý)
  portable.rs      chế độ portable: cấu hình cạnh exe, cảnh báo ổ hệ thống
  app_install.rs   bố cục _App, đọc/so sánh phiên bản, nâng cấp staging/đổi tên sang bên,
                   kiểm tra bản cài đầy đủ (các tệp runtime Electron)
  update.rs        luồng cập nhật: kiểm tra phiên bản, tải, cài, smoke, quay lui
  launch_health.rs máy trạng thái khởi chạy thuần (Starting/Running/AliveNoWindow/Exited)
  launch_log.rs    zalo-launch.log (exe/args/env/PID + kết quả), xoay vòng bằng đổi tên,
                   DedupeLog (gộp các dòng trùng liên tiếp cho bảng)
  net_winhttp.rs   WinHTTP (HEAD + tải dạng stream), redirect theo danh sách cho phép
  signature.rs     xác minh Authenticode, chặn theo CN của publisher
  installer.rs     gọi `/S /D=` im lặng, môi trường chuyển hướng, dọn phần thừa
  smoke.rs         kiểm tra khởi chạy sau khi cài
  paths.rs         kiểm tra danh sách cho phép, tạo thư mục an toàn, lọc thư mục
  shortcut.rs      tạo/kiểm chứng .lnk trên Desktop, làm sạch tên tệp
  autostart.rs     giá trị HKCU\...\Run, trạng thái Task Manager ("StartupApproved")
  autostart_plan.rs kế hoạch khởi động trễ, có thử lại, từng tài khoản một (luồng nền)
  ipc.rs           named pipe theo người dùng: chuyển yêu cầu mở tới Manager đang chạy
  avatar.rs        giải mã avatar thuần Rust + texture egui có cache
  wdir.rs          tiện ích thư mục làm việc chỉ-đọc
  zalo.rs          xác định Zalo.exe (tùy chỉnh / được quản lý / tự động), khởi chạy tách rời
                   và cô lập, nhận diện lại theo --user-data-dir, Job Object theo dõi
  win32.rs         tìm HWND, đưa cửa sổ lên/khôi phục, mutex single-instance, DACL của pipe,
                   truy vấn image/dòng lệnh tiến trình, khớp cây tiến trình an toàn với PID tái sử dụng
  win32_stub.rs    stub ngoài Windows để `cargo check` chạy được trên hệ điều hành khác
  accounts.rs      vòng đời tài khoản, theo dõi phiên bản chạy, chính sách khởi chạy, sức khỏe, xếp cửa sổ
  ui.rs            ứng dụng eframe/egui
  ui_theme.rs      màu sắc + phông chữ tiếng Việt
  widgets.rs       thẻ tài khoản (avatar, huy hiệu trạng thái, nút điều khiển)
tests/
  cli_scenarios.rs chỉ dùng khi phát triển, các kịch bản đầu-cuối bị #[ignore] (chỉ trong thư mục nháp)
installer/
  zalo_rust.iss    script Inno Setup 6
build_installer.ps1
```

## Tệp cấu hình

`%LOCALAPPDATA%\Zalo-Rust\config.json` (hoặc, ở **chế độ portable**, `config.json` cạnh `zalo-manager.exe`):

```json
{
  "storage_root": "E:\\ZaloData",
  "zalo_exe_path": null,
  "zalo_app_mode": "auto",
  "zalo_version": null,
  "update_check_enabled": true,
  "auto_update": false,
  "last_update_check": null,
  "close_zalo_on_exit": false,
  "zalo_panel_show_log": false,
  "accounts": [
    {
      "name": "acc_work",
      "alias": "Công việc",
      "require_qr_every_launch": false,
      "autostart": true
    }
  ],
  "schema_version": 1
}
```

Mọi trường thêm vào cho tính năng Zalo được quản lý đều là `#[serde(default)]`, nên cấu hình do bản build cũ ghi vẫn nạp được nguyên vẹn:

* `zalo_app_mode` — `"auto"` (ưu tiên bản `_App` được quản lý, lùi về đường dẫn tùy chỉnh, rồi tự dò) hoặc `"custom"` (luôn dùng `zalo_exe_path`).
* `zalo_version` — phiên bản đã cài được chọn, ví dụ `"26.11.20"`.
* `update_check_enabled` — chạy kiểm tra phiên bản nền (mặc định `true`).
* `auto_update` — tự cài bản mới hơn (mặc định `false`; không bao giờ chạy khi còn tài khoản đang mở).
* `last_update_check` — thời điểm (giây Unix) của lần kiểm tra thành công gần nhất.
* `close_zalo_on_exit` — đóng mọi Zalo do Manager khởi chạy khi Manager thoát (mặc định `false`; nếu không thì Zalo vẫn tiếp tục chạy).
* `zalo_panel_show_log` — bảng Zalo có hiện nhật ký chi tiết hay không (mặc định `false`; dạng gọn là mặc định).

`autostart` mặc định là `false`, nên cấu hình do bản build cũ ghi vẫn nạp được nguyên vẹn.

### Khi tệp bị hỏng

Một `config.json` tồn tại nhưng không phân tích được sẽ được **sao chép sang `config.json.unreadable` trước mọi việc khác**, rồi mới khởi động với cấu hình mới trống. Bản sao này mang tính bổ sung — bản gốc không bị gỡ hay đổi tên — nên lỗi do sửa tay luôn khôi phục thủ công được.

Dấu BOM UTF-8 ở đầu tệp được chấp nhận có chủ ý: Notepad và `Set-Content -Encoding UTF8` của PowerShell đều thêm BOM, và nếu không xử lý thì các tài khoản sẽ bị loại bỏ trong im lặng.

## Công cụ chỉ dành cho phát triển

Các biến môi trường dưới đây tồn tại **chỉ** để các kịch bản tự động trong `tests/cli_scenarios.rs` chạy mà không đụng tới máy thật. Chúng không thuộc giao diện được hỗ trợ chính thức:

| Biến | Tác dụng |
| --- | --- |
| `ZALO_RUST_DESKTOP_DIR` | Ghi shortcut vào thư mục này thay vì Desktop thật. |
| `ZALO_RUST_RUN_KEY` | Dùng khóa con `HKCU` này thay cho `...\CurrentVersion\Run`. |
| `ZALO_RUST_STARTUP_APPROVED_KEY` | Dùng khóa con này thay cho `...\StartupApproved\Run`. |
| `ZALO_RUST_UPDATE_PROBE` | Chạy kiểm tra phiên bản thật ở chế độ không giao diện, ghi `check.txt` vào thư mục này rồi thoát. Dùng để xác minh đường mạng. |
| `ZALO_RUST_UPDATE_INSTALL` | Chạy toàn bộ quy trình cài thật ở chế độ không giao diện vào thư mục lưu trữ này rồi thoát. Dùng để xác minh đường cài đặt. |

Chạy các kịch bản đó bằng:

```powershell
cargo test --test cli_scenarios -- --ignored --nocapture
```

Chúng chỉ ghi vào một thư mục nháp `%TEMP%` duy nhất, không đụng tới khóa `Run` thật hay Desktop thật, không chạy `Zalo.exe` thật, và không xóa gì — kể cả thư mục nháp của chính chúng.
