# Bot điều khiển từ xa cho Yana (bản nháp, để sau)

Trạng thái (2026-11-30): ý tưởng đã bàn, **chưa duyệt thiết kế, chưa viết code**. Anh Tâm đang bận,
làm lần sau. Dùng cho chính hệ thống Yana, một chủ, không phải sản phẩm chăm khách.

## Đã có sẵn (đọc code và tài liệu, chưa chạy thử)

- `src/remote/`: adapter Discord, feature `discord`. Tin nhắn từ người trong danh sách cho phép chỉ
  trò chuyện được (`tools: &[]`). Chú thích đầu `mod.rs` yêu cầu thiết kế ranh giới quyền trước khi nối tool.
- `.planning/yana-bridge/SPEC.md`: luồng `control` cho lệnh dừng agent và quyết định duyệt.

## Thiết kế đề xuất

Điện thoại -> Discord -> `src/remote` -> Authority của runtime -> nhật ký. Chỉ Authority được quyết.

| Mức | Bot làm được | Rủi ro |
|---|---|---|
| 0 (đã có) | Trò chuyện với model | Thấp |
| 1. Xem | Agent đang chạy, lệnh đang chờ, tình trạng máy, báo xong việc hoặc Giám Thị khóa | Thấp |
| 2. Dừng và duyệt | Dừng agent, đồng ý hoặc từ chối một lệnh cụ thể | Cao |
| 3. Giao việc | Chạy vài việc định sẵn (test, kiểm tra) | Cao nhất |

## Luật cứng

- Một chủ duy nhất, nhận theo ID tài khoản, không theo tên hiển thị.
- Chữ gõ tự do chỉ là trò chuyện. Hành động phải qua lệnh cố định hoặc nút bấm.
- Duyệt gắn đúng mã yêu cầu, dùng một lần, có hết hạn.
- Tin duyệt hiện nguyên văn lệnh, che khóa và mật khẩu.
- Không bao giờ làm từ xa: gỡ khóa Giám Thị, đổi luật, đọc secret. Dừng thì luôn được.
- Mất mạng hoặc hết giờ thì coi là từ chối.

## Lộ trình

1. Mức 1 cùng lệnh dừng.
2. Soát bảo mật rồi mới làm duyệt lệnh: cần anh duyệt thiết kế riêng và hai agent review.
3. Mức 3 sau cùng.

## Chưa quyết

- Giữ Discord (đã có code) hay làm thêm Telegram.

## Ý liên quan đã thấy cùng ngày (chưa làm)

Truth Gate (`core/hooks/truth-gate-guard.sh`), chạy thử ngày 30/11:
- Không cảnh báo với câu khẳng định bằng tiếng Việt.
- Không cảnh báo khi lần kiểm gần nhất trong sổ bị `failed`.
- Chưa kiểm: hook có nhận được mã thoát của lệnh từ Claude Code hay không.
