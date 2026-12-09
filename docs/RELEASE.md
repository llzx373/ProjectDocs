# 发布指南

本文面向维护者。当前公开版本为 **v0.1.5**（此前版本 v0.1.4 / v0.1.3 / v0.1.2 / v0.1.1 / v0.1.0），发布产物必须来自已提交、已推送的标签提交。

## 1. 发布前检查

```powershell
git status --short
cargo test --workspace --locked
.\run.ps1 -Verify
pwsh -NoProfile -File installer\test-install.ps1
cargo build --release --locked --bin editor
```

同时确认：

- `Cargo.toml` 的版本与目标标签一致；
- `CHANGELOG.md`、`README.md`、`docs/FEATURES.md`、`docs/USER-MANUAL.md` 和 `docs/RELEASE-NOTES-v<版本>.md` 已更新；
- 截图来自当前界面，链接与快捷键经过核对；
- 工作区干净，没有未提交源码或文档；
- 已明确发行包是否有 Authenticode 签名，不要沿用过期声明。

## 2. 本地打包

```powershell
pwsh -NoProfile -File installer\build-installer.ps1
```

脚本在 `dist/` 生成：

- `ProjectDocs-<版本>-win64.zip`：便携版；
- `ProjectDocs-<版本>-win64-Setup.zip`：当前用户安装版；
- `SHA256SUMS.txt`：两个 ZIP 的 SHA-256；
- 对应解压目录及 `RELEASE.txt`。

两个 ZIP 都包含 README、详细功能说明、完整用户手册与截图、变更记录和双许可证。安装脚本在沙箱中的验收不会改写真实注册表或用户 PATH。

## 3. 标签与 GitHub Release

```powershell
git switch main
git pull --ff-only origin main
git tag -a v0.1.5 -m "ProjectDocs v0.1.5"
git push origin main
git push origin v0.1.5
```

标签会触发 `.github/workflows/release.yml`：Windows runner 运行测试、构建两个 ZIP、执行安装器沙箱验收，并用 GitHub CLI 创建 Release、上传 ZIP 和 `SHA256SUMS.txt`。

若需手工发布本地已验收的产物：

```powershell
gh release create v0.1.5 `
  dist\ProjectDocs-0.1.5-win64.zip `
  dist\ProjectDocs-0.1.5-win64-Setup.zip `
  dist\SHA256SUMS.txt `
  --title "ProjectDocs v0.1.5" `
  --notes-file docs\RELEASE-NOTES-v0.1.5.md `
  --verify-tag
```

## 4. 发布后验收

- 在无痕/未登录浏览器打开 Release 页面，确认两个 ZIP、校验文件和说明均可下载；
- 下载后核对 `Get-FileHash` 与 `SHA256SUMS.txt`；
- 在干净 Windows 用户环境分别验证便携版启动和安装版安装 → `editor .` → 覆盖升级 → 卸载；
- 检查 README 截图、用户手册相对链接和 CI badge；
- 若上传了错误文件，优先上传修正后的新补丁版本；不要静默替换已被他人下载的产物。

## 5. 签名边界

当前 GitHub Release 不使用仓库里的开发者自签名证书。若以后引入 OV/EV 签名，应把签名步骤加入发布工作流，并同步修改 README、用户手册、SECURITY 和发布说明；私钥与 PFX 不得提交到仓库。
