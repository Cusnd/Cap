# Cap Local for Windows x64

这是基于 [CapSoftware/Cap 的 cap-v0.7.1](https://github.com/CapSoftware/Cap/tree/cap-v0.7.1) 构建的非官方 Windows 版本。桌面应用位于 [apps/desktop-gpui](../../apps/desktop-gpui)，[changes.txt](changes.txt) 列出相对该标签修改和新增的应用文件。

- **Studio** 在本地录制与编辑。导出时可选择本地文件、Google Drive 直传或桌面同步文件夹。手动直传不会主动添加公开权限。
- **极速录制** 在屏幕、窗口或区域录制过程中分块上传。停止后保留本地 MP4，上传和权限检查成功后自动复制 Drive 链接。仅录摄像头或无法合并分片时，会在停止后上传完整 MP4。
- **分享范围** 默认为获得链接的任何人均可查看。需要限制访问时，请在录制前关闭该选项。Drive 可能需要一段时间处理视频，才能在线播放。

首次使用请按[中文使用说明](使用说明.txt)配置自己的 Google 桌面 OAuth 客户端，授权范围为 `drive.file`。直传和极速录制不依赖 rclone 或 Google Drive 桌面版。请将客户端 JSON、授权令牌及本机生成的 Cargo 配置留在本地。

## 从 Git 仓库准备构建目录

构建脚本沿用源码压缩包的目录结构，应用源码放在 `cap` 子目录，脚本及下载的依赖放在它的上一级。在 PowerShell 7 中选择一个空的短路径目录，例如以下命令使用 D 盘的 NTFS 分区。

```powershell
New-Item -ItemType Directory -Path D:\CapBuild | Out-Null
Set-Location D:\CapBuild
git -c core.autocrlf=false -c core.longpaths=true clone --single-branch --branch cap-local-windows https://github.com/Cusnd/Cap.git cap
Copy-Item -Path .\cap\tools\cap-local-windows\* -Destination . -Recurse
```

按 [BUILD-LOCAL.txt](BUILD-LOCAL.txt) 准备 Rust、MSVC、Windows SDK、libclang、FFmpeg 和运行库。在刚才的构建目录中运行以下命令。

```powershell
python .\deps.py
python .\download.py
```

确认没有依赖下载失败后，在同一目录继续构建。

```powershell
python .\configure.py
.\build.ps1
```

编译结果在 `t/release/`。请按 [BUILD-LOCAL.txt](BUILD-LOCAL.txt) 分别编译辅助程序，复制 DLL、资源和许可证文件，组装可运行目录。此分支提供源码和构建脚本，未附带编译产物或 Google 凭据。

## 离线测试

完成构建后，在构建目录中运行以下命令。第一项使用本机模拟服务验证上传和授权流程，第二项使用合成媒体验证分片封装。测试无需 Google 账号。脚本中部分 Rust 库的文件名带有构建哈希，若本机版本不同，请按构建说明调整。

```powershell
python .\instant_probe.py
pwsh -NoProfile -File .\instant-probe\probe.ps1
```

上游许可证和各组件的声明继续适用，详见[仓库许可证](../../LICENSE)。本地修改按 AGPL-3.0 提供。
