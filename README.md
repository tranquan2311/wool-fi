# Wool-Fi

Tên ghép từ *wool* (len) và *Wi‑Fi*. Trước đây là KetNoi; dữ liệu cũ vẫn nằm ở `%LOCALAPPDATA%\KetNoi` và được dùng tiếp.

Kết nối máy tính với nhau và với điện thoại qua Wi‑Fi/LAN: điều khiển từ xa, gửi file, ảnh, video, tin nhắn, liên kết.
Không cần Internet (trừ khi cập nhật), không cần tài khoản, điện thoại không cần cài app.

## Tải về

**[Tải Wool-Fi.exe](https://github.com/tranquan2311/wool-fi/releases/latest/download/Wool-Fi.exe)** (Windows, không cần cài đặt).
File chưa có chữ ký số nên Windows có thể cảnh báo: bấm **More info**, rồi **Run anyway**.

## Cách dùng

1. Mở `Wool-Fi.exe` trên máy tính. Nếu Windows Firewall hỏi, bấm cho phép.
2. Bấm dấu **+** (Thêm thiết bị). Điện thoại cùng Wi‑Fi: quét mã QR. Máy tính khác: mở địa chỉ đang hiện rồi nhập mã 6 số.
3. Chọn "Mọi thiết bị" hoặc một thiết bị để gửi riêng. Có thể kéo thả file, dán ảnh bằng Ctrl+V.

File nhận được nằm trong `Downloads\Wool-Fi` (hoặc `Downloads\KetNoi` nếu bạn đã dùng từ bản cũ). Thư mục được gói thành file .zip (tối đa 4 GB mỗi thư mục; chọn thư mục từ máy tính, không chọn được từ điện thoại).

Wool-Fi chạy ẩn ở biểu tượng cạnh đồng hồ: bấm để mở lại cửa sổ, bấm chuột phải rồi chọn **Thoát** để tắt hẳn. Đóng cửa sổ thì Wool-Fi vẫn chạy.

Wool-Fi có cửa sổ riêng, không mở qua trình duyệt. Trong mục **Máy khác**, bấm **Điều khiển** để vào thẳng máy đó, hoặc bấm tên máy để nhắn tin, gửi file; mỗi máy là một cửa sổ. Liên kết trong tin nhắn thì mở bằng trình duyệt của bạn. Cửa sổ dùng WebView2 có sẵn trong Windows 10 và 11; máy nào thiếu thì Wool-Fi mở bằng Edge như trước.

## Cài đặt máy này

Bấm nút cài đặt cạnh tên máy.

- **Tự chạy cùng Windows**: chạy ẩn sau khi bạn đăng nhập Windows. Trước khi đăng nhập thì chưa vào từ xa được.
- **Không cho máy ngủ**: để lúc nào cũng vào từ xa được. Màn hình vẫn tắt bình thường.
- **Tự ngắt khi không dùng**: bên điều khiển không thao tác gì trong 30 phút thì phiên tự ngắt, có báo trước 1 phút. Đổi số phút trong mục cài đặt; để 0 là không tự ngắt.
- **Bật máy từ xa**: Wool-Fi trên một máy đang bật sẽ hiện nút **Bật máy** cho các máy từng mở Wool-Fi trong mạng mà nay đã tắt hoặc ngủ. Nếu chỉ có một máy tính thì dùng một app Wake-on-LAN trên điện thoại với địa chỉ MAC trong mục cài đặt. Máy cần bật phải hỗ trợ Wake-on-LAN (bật trong BIOS và trong card mạng) và nên cắm dây mạng; qua Wi‑Fi thường không được.
- **Cập nhật**: khi có bản mới, cửa sổ Wool-Fi hiện nút **Cập nhật**. Bấm vào là Wool-Fi tự tải từ GitHub, kiểm tra file, thay và mở lại; dữ liệu giữ nguyên. Bản mới không chạy được thì tự quay về bản cũ. Wool-Fi hỏi GitHub mỗi ngày một lần, không cần tài khoản. Máy dùng bản 1.4.0 trở về trước phải thay file bằng tay một lần.

Điện thoại không vào được: kiểm tra cùng Wi‑Fi (không phải Wi‑Fi khách), và Firewall đã cho phép Wool-Fi. Nếu Wi‑Fi nhà bạn đang đặt là "Public network", hãy đổi thành "Private network" trong Settings > Network & internet > Wi‑Fi > (tên mạng), hoặc cho phép Wool-Fi ở cả hai loại mạng.

## Điều khiển từ xa

Máy được điều khiển phải chạy Windows và đang mở Wool-Fi. Máy điều khiển là máy tính hoặc điện thoại, chỉ cần trình duyệt.

1. Kết nối tới máy đó (quét QR hoặc nhập mã), rồi bấm **Điều khiển máy này**.
2. Người ngồi trước máy bấm **Yes**. Muốn vào khi không có ai: trên máy đó chọn thiết bị, bấm **Quyền** và bật "Điều khiển không cần hỏi".
3. Hoặc đặt **mật khẩu cố định** trong phần cài đặt của Wool-Fi (ít nhất 8 ký tự). Thiết bị nhập đúng thì vào thẳng, không cần bấm Yes; tích "Ghi nhớ" thì lần sau không phải nhập. Đổi hoặc xoá mật khẩu sẽ huỷ mọi ghi nhớ.
4. Ngắt bất cứ lúc nào bằng nhãn xanh ở góc dưới phải của máy đang bị điều khiển. Máy có nhiều màn hình thì nhãn nằm ở đúng màn hình bên kia đang xem.

**Quyền của từng thiết bị**: trên máy bị điều khiển, chọn thiết bị trong cửa sổ Wool-Fi, bấm **Quyền** rồi bật hoặc tắt: di chuột và bấm nút, gõ phím, chép dán chữ, gửi file, nghe âm thanh, vẽ lên màn hình. Đổi lúc đang điều khiển cũng có hiệu lực ngay; tắt hết thì bên kia chỉ xem. Khi đang bị điều khiển, chỉ người ngồi trước máy mới bật thêm quyền được.

**Ưu tiên máy chính**: khi người ngồi trước máy đang dùng chuột hoặc phím, thao tác từ xa bị bỏ qua, tới khi họ dừng tay 1 giây.

Trên máy tính, thanh nút nằm phía trên. Khi **Toàn màn hình** thì thanh nút tự ẩn, đưa chuột lên mép trên để hiện lại.

Trên điện thoại: vuốt để di chuột, chạm để bấm, giữ để kéo; hai ngón chạm là chuột phải, vuốt là cuộn, chụm là phóng to.
iPhone: bấm **Toàn màn hình** để xoay ngang và ẩn thanh nút (dùng được cả khi khoá xoay), nút **Phím** mở bàn phím nằm ngang cùng hình. Bàn phím này gửi phím thật, nên gõ tiếng Việt bằng Unikey/EVKey trên máy tính. Muốn ẩn luôn thanh Safari: Chia sẻ > Thêm vào MH chính, rồi mở từ màn hình chính (lần đầu phải nhập mã lại).
**Âm thanh**: tự bật sau lần chạm hoặc bấm đầu tiên vào màn hình; bấm nút này để tắt hoặc bật lại. **Gửi file**: đưa file sang máy đó ngay trong lúc điều khiển; trên máy tính có thể kéo thả file, thư mục hoặc dán bằng Ctrl+V.
**Ping**: gọi nhau bằng chuông, cả hai chiều. Ở máy đang bị điều khiển, bấm **Ping** trên nhãn xanh hoặc trong cửa sổ Wool-Fi thì thiết bị đang điều khiển kêu chuông và hiện "đang gọi bạn". Bên điều khiển bấm **Ping** trên thanh nút thì máy kia kêu.
**Vẽ**: bấm nút này rồi kéo để vẽ lên màn hình máy đó, có 4 màu, nét đậm, hoàn tác và xoá hết. **Chữ**: bấm vào một chỗ rồi gõ, Enter là xong. **Tẩy**: chạm vào nét hoặc chữ nào thì xoá nét hoặc chữ đó. Người ngồi trước máy thấy nét vẽ nhưng vẫn bấm chuột bình thường. Nét vẽ mất khi đổi màn hình hoặc khi ngắt.
Trên máy tính: Ctrl+C / Ctrl+V dùng được qua lại giữa hai máy (chữ).

Giới hạn: không thấy màn hình khoá và hộp thoại UAC; muốn điều khiển cửa sổ chạy quyền quản trị thì phải mở Wool-Fi bằng "Run as administrator". Không điều khiển được điện thoại.

## Dùng khi ra ngoài (Tailscale)

1. Cài Tailscale trên máy tính và điện thoại, đăng nhập **cùng một tài khoản**, bật cả hai.
2. Trong cửa sổ Wool-Fi, bấm dấu **+**, ở ô địa chỉ chọn dòng có chữ **(Tailscale)**, rồi quét mã QR bằng điện thoại.
3. Lần đầu qua địa chỉ này phải nhập mã hoặc mật khẩu lại, vì trình duyệt ghi nhớ riêng cho từng địa chỉ. Nên dùng luôn địa chỉ này cả khi ở nhà.

Wool-Fi tự tìm các máy tính khác đang mở Wool-Fi (cổng 47800) trong cùng tài khoản Tailscale. Tailscale mã hoá đường truyền. Dùng 4G thì tốn dung lượng, nhất là khi màn hình có video hoặc game: bấm **Ưu tiên tốc độ** để giảm bớt.

Dùng được cả với `tailscale serve` (https). Wool-Fi chặn `tailscale funnel`, và đừng mở cổng Wool-Fi thẳng ra Internet.

## An toàn

- Phải có mã 6 số mới vào được; sai 5 lần bị khoá 5 phút. Chỉ nhận kết nối từ mạng nội bộ.
- Dữ liệu, kể cả màn hình và phím gõ khi điều khiển từ xa, đi trong mạng bằng HTTP, **không mã hoá** (trừ khi qua Tailscale). Chỉ dùng ở mạng bạn tin tưởng, đừng dùng ở Wi‑Fi công cộng.
- File gửi riêng chỉ người nhận tải được, nhưng vẫn lưu trên máy chủ nên người dùng máy đó đọc được.

## Biên dịch

    cargo test
    cargo build --release

Nếu báo lỗi `LNK1104` do đường dẫn quá dài, đặt `CARGO_TARGET_DIR` sang thư mục ngắn, ví dụ `C:\t`.
Xem các tuỳ chọn: `Wool-Fi.exe --help`. Mới được thử trên Windows; trên macOS/Linux không có phần bị điều khiển từ xa.