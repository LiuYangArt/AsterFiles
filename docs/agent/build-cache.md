# 构建与缓存策略

## 日常入口

首次准备运行 `python tools/build.py setup`，按 `rust-toolchain.toml` 安装固定 Rust（含 rustfmt、Clippy）并下载校验过的预编译 kache 0.27.0 至 `.cache/tools/`（不安装系统服务，不改全局 Cargo 配置）。

```powershell
python tools/build.py build --locked
python tools/build.py test --workspace --locked
python tools/build.py run --locked
python tools/build.py status
python tools/build.py clean
```

- `build.py` 在构建前后自动维护缓存（失败也收尾）；直接跑 `cargo` 后可补跑 `python tools/build.py finish`。
- 禁止覆盖 `CARGO_TARGET_DIR` 或 `RUSTC_WRAPPER` 绕开受管目录。

## 存储与预算

| 内容 | 路径 | 策略 |
| :--- | :--- | :--- |
| 当前编译输出 | `target/` | 8 GiB 收尾预算（按 Windows `AllocationSize` 计） |
| 编译结果缓存 | `.cache/kache/` | 4 GiB blob 预算，由 kache GC 淘汰 |
| 缓存工具与索引 | `.cache/` | 与 `target/` 合计不超过 13 GiB |
| 验证产物 | `artifacts/` | 不计入编译缓存，不自动清理 |

- 仅在超预算或主动 `clean` 时回收编译树；最终 Debug/Release EXE 与 PDB 保留供手动测试；正在运行的 Cargo/rustc 会阻止清理；受管目录内遇到符号链接或目录联接直接拒绝。
- Debug/Test 关闭 Cargo 增量编译与 kache 自适应增量，避免双份增量数据膨胀。

## kache 限制与 CI 策略

- 本地 NTFS 默认复制恢复缓存，不启用不安全的 Windows 硬链接恢复；开启 `local-only`，不上传远端、不常驻后台服务。
- Windows 可执行文件链接不走缓存，Slint/Skia 构建脚本输出不保证全部命中；若小改动触发全量重编，先查 `artifacts/logs/verify-build-cache.log` 是否因超预算被清理。
- Windows CI 与标签构建均先执行 `build.py setup`，仅缓存 Cargo 下载目录与 `.cache/kache`（不缓存 `target/`），且仅 `main` 保存缓存。
