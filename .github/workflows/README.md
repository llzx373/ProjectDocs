# 发布配置

- `ci.yml`：`main` 推送和 Pull Request 在 Windows 上运行全部测试、Release 构建和安装器沙箱验收。
- `release.yml`：推送 `v*` 标签后构建便携版/安装版 ZIP，生成 SHA-256，并创建 GitHub Release。

发布新版本前，需添加 `docs/RELEASE-NOTES-v<版本>.md`，并确保 `Cargo.toml` 中的版本与标签一致。完整流程见 [../docs/RELEASE.md](../docs/RELEASE.md)。
