# Báo cáo sửa installer Yana AI · 2026-12-13

Các thay đổi nằm trong worktree `/Volumes/Dự án/Yana-AI-codex-installfix`, nhánh `fix/install-guards-codex`. Cả 11 mục có test đỏ trên bản staged ban đầu và xanh sau sửa. Bộ mở rộng gồm 80 test xanh trên Python 3.9.6.

## Đã kiểm

### Test đỏ và xanh cho từng mục

Chạy đúng cùng lệnh trước và sau khi sửa mã. TMPDIR trỏ vào `.planning/yana-market` của worktree riêng và PYTHONDONTWRITEBYTECODE=1.

```sh
python3 -m pytest -q --tb=line tests/test_guard_installer.py tests/test_install_project.py::InstallProjectTests::test_codex_only_install_registers_no_claude_guards
```

Kết quả đỏ `19 failed in 1.87s`, mã thoát 1. Kết quả xanh `19 passed in 7.33s`, mã thoát 0. Tên trong bảng là test thuộc `tests/test_guard_installer.py` trừ mục 5.

| Mục | Test | Kết quả đỏ đã quan sát | Hành vi được xác nhận sau sửa |
|---|---|---|---|
| 1 | `test_package_includes_guard_index` | Thiếu dòng force-include wheel. Hai gói dựng trên mã cũ cũng in `guards/index.yml in wheel False in sdist False` | `pyproject.toml:86` đưa `guards/` vào wheel và dòng 100 đưa vào sdist. Kiểm tra thực tế bên dưới |
| 2 | `test_javascript_migration` ×2, `test_without_node` | Cả hai lệnh Bash cũ còn nguyên cho file JS. Thiếu Node vẫn trả 0 khi cài riêng | `guard_settings.py:121` chọn Node và nhận hai dạng cũ. `guard_installer.py:95` phân loại thiếu runtime. Cài riêng trả 1, cài all bỏ qua JS và chuyển cảnh báo ra stderr |
| 3 | `test_missing_jq` ×2 | Cả project installer và guard CLI trả 0 trong PATH thiếu jq. Phép thử CLI trước đó xác nhận cả hai ghi settings | `install_project.py:252` và `guard_installer.py:132` dừng trước khi ghi settings, in cách cài jq và trả lần lượt 3 và 1 |
| 4 | `test_missing_source_fails_all`, `test_project_all_reports_missing_source` | Thiếu nguồn hook nhưng cả hai đường cài all trả 0. Project vẫn báo guard hoạt động | `guard_installer.py:106` kiểm nguồn trước khi sửa settings, trả 1 nếu thiếu. `install_project.py:82` báo thất bại và trả 3. Nhóm `unsupported` và `needs_runtime` được báo riêng |
| 5 | `test_install_project.py::InstallProjectTests::test_codex_only_install_registers_no_claude_guards` | Codex lite thiếu `architecture/SKILL.md` | `install_files.py:224` gọi sync Codex theo mặc định đầy đủ. Test kiểm tra cả skill architecture và adapter lệnh verify. Đã chạy `git -c core.fsmonitor=false restore --source=origin/main --staged --worktree -- core/scripts/sync_codex.py`, mã thoát 0 |
| 6 | `test_matcher_migration`, `test_migration_preserves_unrelated_hooks` | db-protect còn matcher rỗng. api-destruct-guard giữ sai nhóm | `guard_settings.py:151` và dòng 167 chuyển lệnh sang nhóm Bash, dọn nhóm vừa rỗng và giữ hook khác cùng metadata của entry được chuyển |
| 7 | `test_timeout_wrapper_is_preserved` | Sau cài, db-protect xuất hiện 2 lần thay vì 1 | `guard_settings.py:132` nhận tham chiếu tới file từ lệnh tùy chỉnh. `guard_installer.py:149` báo custom và giữ wrapper. Status nhận diện custom. Remove giữ script nếu wrapper còn tham chiếu |
| 8 | `test_reject_guards_without_claude` ×2 | Codex và Antigravity với `--guards` trả 0 thay vì 2 | `install_project.py:151` từ chối tổ hợp cờ khi parse. Cả hai target vẫn rỗng |
| 9 | `test_direct_writes_ignore_backup` ×2 | Cài và gỡ trực tiếp thiếu dòng ignore backup | `guard_settings.py:28` bổ sung từng dòng còn thiếu vào .gitignore. Dòng 96 gọi phần này trước khi tạo backup hoặc temp. Test bao phủ `install` và `remove` |
| 10 | `test_guard_lock_spans_read_and_write`, `test_four_concurrent_installers_match_one` | Test xác nhận khóa thất bại vì không có lock file. Test bốn tiến trình cũng thiếu lock file, dù lần chạy cũ ghi ra cùng kết quả tuần tự | `guard_settings.py:40` giữ `flock` trên file ổn định trong `.claude/state/`. Cả install và remove giữ khóa khi đọc và ghi. Bốn tiến trình cài all đều trả 0 và settings.json giống từng byte so với một tiến trình |
| 11 | `test_recursion_is_invalid_json` | `RecursionError` giả lập thoát ra ngoài | `guard_settings.py:52` xử lý lỗi đệ quy như cấu hình không đọc được, trả mã 2 và giữ nguyên nội dung |

### Kiểm tra tích hợp trên mã cuối

| Lệnh | Đầu ra thực |
|---|---|
| `python3 -m pytest -q -p no:cacheprovider tests/test_guard_installer.py tests/test_install_project.py tests/test_global_install.py tests/test_hook_execution_paths.py` | `79 passed in 36.36s` |
| `bash core/tests/codex/test-codex-support.sh` | `Codex sync check: 100 agents, 2036 skills, 170 commands, 0 missing or stale`. Parity báo `Active hooks: 44/44`. Kết thúc `Result: PASS` |
| `python3 -m py_compile core/scripts/*.py` và `/usr/bin/python3 -m py_compile core/scripts/*.py` | Cả hai trả 0 với 73 script. Cache biên dịch đặt trong thư mục tạm của worktree |
| `git -c core.fsmonitor=false diff --check HEAD` | Mã thoát 0, không có đầu ra |
| `git -c core.fsmonitor=false diff HEAD -- core/config/core-lock.json core/scripts/sync_codex.py` | Không có đầu ra |

Kiểm tra AST trên bốn tệp installer sau cập nhật.

| Tệp | Số dòng | Hàm dài nhất | Số tham số tối đa |
|---|---:|---:|---:|
| `core/scripts/guard_installer.py` | 243 | 34 | 2 |
| `core/scripts/guard_settings.py` | 177 | 26 | 2 |
| `core/scripts/install_project.py` | 289 | 45 | 3 |
| `core/scripts/install_files.py` | 238 | 38 | 5 |

### Kiểm tra runtime trên Python 3.9.6

Theo yêu cầu bổ sung, tạo môi trường ảo tạm bằng `/usr/bin/python3 -m venv D/venv` trong worktree. Cài wheel từ PyPI vào môi trường này bằng `D/venv/bin/python -m pip --isolated install --no-cache-dir --disable-pip-version-check --index-url https://pypi.org/simple/ --only-binary=:all: 'pytest>=8.4.2,<9' 'PyYAML>=6.0.3,<7'`. Pip báo `Successfully installed` với `pytest-8.4.2` và `PyYAML-6.0.3`. `D/venv/bin/python --version` trả `Python 3.9.6`. Môi trường tạm tự dọn sau mỗi lượt chạy.

- `D/venv/bin/python -m pytest -q -p no:cacheprovider tests/test_install_project.py tests/test_guard_installer.py tests/test_hook_execution_paths.py` trả `44 passed in 18.18s`, mã thoát 0.
- Lần đầu thêm `tests/test_global_install.py` vào lệnh trên, pytest dừng lúc thu thập ở dòng 15, mã thoát 2. Python 3.9 đánh giá trực tiếp annotation `str | None` và trả `TypeError: unsupported operand type(s) for |: 'type' and 'NoneType'`.
- Thêm `from __future__ import annotations` tại `tests/test_global_install.py:3` để trì hoãn đánh giá annotation. Chạy lại `D/venv/bin/python -m pytest -q -p no:cacheprovider tests/test_install_project.py tests/test_guard_installer.py tests/test_global_install.py tests/test_hook_execution_paths.py`. Đầu ra `80 passed in 24.53s`, mã thoát 0.
- Trong cùng lượt chạy, `tests/test_guard_installer.py:183` đặt `guard_settings.fcntl = None` qua monkeypatch. Test xác nhận cài db-protect vào nhóm Bash, gỡ được guard và không tạo file khóa.

### Wheel và sdist

Dựng bằng `python3 -m hatchling build -t wheel -d D` và `python3 -m hatchling build -t sdist -d D`. D là thư mục tạm trong worktree riêng. Dùng `unzip -l` và `tar -tzf`, lọc với `grep guards/index.yml`. Sau đó giải nén wheel vào `D/site-packages` và chạy `python3 D/site-packages/yana_ai/core/scripts/install_project.py "D/sample project" --engine claude --profile lite --no-audit --supervisor skip`. Thư mục làm việc của tiến trình là D.

```text
15722  02-02-2020 00:00   yana_ai/guards/index.yml
yana_ai-1.5.7/guards/index.yml
sdist entries under .planning 0
wheel installer exit 0
registered ['api-destruct-guard', 'audit-log', 'db-protect', 'guard-destructive', 'token-scope-guard']
```

Bản sdist đầu tiên sau khi thêm guards/ còn kéo theo `guards/index.yml` của fixture bên dưới `.planning/yana-market/pytest-of-vutam`. Thêm exclude `/.planning/` cho sdist. Kết quả trên được lấy từ lần dựng lại khi fixture vẫn có mặt. Đã dọn thư mục pytest tạm tạo bởi phiên này sau khi dựng gói.

Dựng lại gói theo đường phát hành từ sdist. Chạy `python3 -m hatchling build -t sdist -d D`, giải nén bằng `tar -xzf` vào D, rồi chạy `python3 -m hatchling build -t wheel -d D` từ nguồn giải nén. Kiểm tra nội dung wheel bằng ZipFile, sau đó chạy lại installer trên một dự án tạm.

```text
wheel from sdist contains yana_ai/guards/index.yml
wheel from sdist contains yana_ai/core/scripts/guard_settings.py
wheel from sdist contains yana_ai/core/scripts/install_files.py
installer from rebuilt wheel exit 0 registered guards 5
```

### Ba hook JavaScript

Cài riêng từng guard bằng `python3 core/scripts/guard_installer.py install NAME --target D`, đọc lệnh trong settings, chạy bằng `bash -c COMMAND` với stdin JSON. Cả ba trả mã 0. Context monitor phát cảnh báo PostToolUse khi payload có 170.000 token. GitNexus trả thêm ngữ cảnh PreToolUse khi chạy executable giả lập. Tool Attention trả báo cáo PostToolUse ở lần gọi thứ 50 từ state mẫu.

Chạy thêm CLI Claude Code thật bằng `claude -p` trong dự án tạm, bật duy nhất Bash và cho phép lệnh `grep needle sample.txt`. Cấu hình Claude, state của hook và dữ liệu thử nằm trong worktree riêng. Lệnh dùng `--settings`, `--strict-mcp-config`, `--no-session-persistence` và mô hình giả lập tại `127.0.0.1`; phản hồi đầu tiên yêu cầu Bash, phản hồi thứ hai xác nhận đã nhận kết quả tool. CLI nhận ba hook do installer đăng ký. GitNexus dùng executable giả lập để tránh gọi dịch vụ ngoài. Tool Attention dùng state mẫu 49 tool calls có một tool MCP. [Tài liệu cấu hình Claude Code](https://code.claude.com/docs/en/settings)

```text
Claude CLI exit 0 fixture events ['tool_use', 'tool_result']
GitNexus marker present True
context state present True
tool-attention state 50 50
```

### Phạm vi thay đổi

- `core/scripts/guard_settings.py` và `core/scripts/install_files.py` tách thao tác với settings, scaffold và chép file khỏi hai điểm vào CLI.
- `guard_installer.py`, `install_project.py`, `pyproject.toml`, `tests/test_guard_installer.py` và `tests/test_install_project.py` cập nhật theo bảng.
- Đợt kiểm bổ sung sửa cách đánh giá annotation ở `tests/test_global_install.py` và thêm test giả lập thiếu `fcntl` trong `tests/test_guard_installer.py`.
- Hai matcher Bash trong `guards/index.yml` thuộc bản staged ban đầu. Giữ nguyên hai dòng đó.
- Các chỉnh sửa mới nằm ở working tree. Lệnh hoàn nguyên riêng `sync_codex.py` cập nhật index của worktree riêng theo mục 5. Git lưu index này dưới `.git/worktrees/Yana-AI-codex-installfix` của kho mẹ. Không có commit, push hoặc thay đổi tệp làm việc ở kho mẹ.

## Chưa kiểm

- Nhánh thiếu `fcntl` đã chạy bằng mô phỏng trên macOS. Chưa chạy trực tiếp trên một hệ điều hành không có `fcntl`.
- Đã kiểm bộ điều phối hook trong CLI Claude Code. Mô hình và GitNexus dùng fixture cục bộ. Chưa kiểm với dịch vụ mô hình từ xa hoặc một index GitNexus thật.
- `PLAN-2-TUAN.md` và `patches/install-guards-default-and-lite.patch` không có trong worktree riêng. Em dựa vào 11 yêu cầu trong tệp đề bài và diff staged đã đối chiếu.

## Suy đoán

- Khóa tại `.claude/state/` tuần tự hóa các tiến trình installer cùng target. Hai dự án có symlink trỏ chung một settings.json đích sẽ có hai khóa độc lập. Tình huống này chưa được thử.
- Cài all có thể dùng nhiều hook với phụ thuộc ngoài jq và Node. Kết quả đăng ký và test về đường dẫn chưa xác nhận toàn bộ các hook tùy chọn chạy trong từng môi trường người dùng.

## Chỗ không đồng ý với bản vá ban đầu

- Mất jq cần trả thất bại trước khi ghi. Test đỏ cho thấy bản staged báo thành công ở cả hai CLI và vẫn ghi settings.
- Chỉ so sánh chuỗi lệnh đầy đủ làm wrapper bị đăng ký trùng. Chỉ thay chuỗi tại chỗ giữ matcher cũ. Hai trường hợp cần xử lý riêng để bảo toàn cấu hình hiện có.
- Khi một phần cài đặt thất bại, kết quả hướng người dùng kiểm tra các đăng ký hiện tại. Việc thất bại không chứng minh target chưa có hook nào.
