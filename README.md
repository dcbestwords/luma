# Luma 启动器

一个常驻后台、键盘优先的 Windows 应用启动器。按下热键即可呼出，输入名称、拼音或首字母即可打开应用、收藏的网址，或者直达 Windows 系统设置页。用 Rust + [CPUI](https://crates.io/crates/cpui) 自绘界面，无 WebView、无 Electron，单文件约 10 MB。

![v0.1.1](docs/screenshots/v0.1.1.png)

## 功能

- **键盘优先**：`Alt + Space` 唤起 / 隐藏，占用时自动回退到 `Ctrl + Alt + Space`、`Ctrl + Shift + Space`；方向键选择、`Enter` 打开、`Esc` 逐级返回。
- **应用搜索**：从 `shell:AppsFolder` 枚举已安装应用（含 UWP），支持中文名、英文名、拼音全拼与首字母，例如 `jsq` 可命中「计算器」。
- **网址精灵**：把自己常逛的站点做成卡片，支持分组与分类、标题和描述、站点 favicon 自动抓取与本地缓存、删除后进回收站；收录的网址与系统应用在同一个列表里被搜索，备份文件与 uTools「网址精灵」的 `data.json` 互通。
- **系统设置直达**：输入「显示」「蓝牙」「默认应用」等关键词直接打开对应 Windows 设置页。
- **固定项**：`Ctrl + D` 固定 / 取消固定（最多 9 项），`Ctrl + 1…9` 直达；固定项在主窗口里以 7 列图标网格展示。
- **无结果时搜网页**：列表没有匹配项时，最后一行变成「用 必应 搜索 …」，`Enter` 交给默认浏览器；搜索引擎可切换必应 / 百度 / Google / DuckDuckGo。
- **紧凑空态**：没有搜索词时只显示搜索框与已固定，窗口高度随内容变化，不占用屏幕。
- **懒加载图标**：当前帧可见的条目才向后台线程请求图标，冷启动与内存占用不随结果数量线性增长。
- **新装应用不用重启**：呼出时按设定的间隔（默认 30 秒）在后台重扫应用列表，结果没变就不重绘；新装的应用直接出现在列表里，卸载的自动消失，固定项和图标不会错位。设置里可改为 1 分钟、5 分钟或关闭，托盘菜单也可以手动「立即刷新应用列表」。
- **其它**：最近使用排序、条目别名与隐藏、开机自启（`HKCU\...\Run`）、托盘常驻、单实例、便携模式、暗色磨砂玻璃界面。
- **全盘文件搜索**（默认关闭，需在设置里手动开启）：装了 [Everything](https://www.voidtools.com/)（1.4+）并让它常驻后，搜索结果的首行会多出「在文件中查找 “…”」，回车进入独立的文件模式；`Ctrl + F` 可从空搜索框直接进入。界面里没有混排，应用 / 网址的排序完全不受影响。搜索走 Everything 的原始 IPC，不打包它的 DLL、不起子进程、也不自己建索引，单次往返 15–20 ms；结果按扩展名缓存图标，`Enter` 打开、`Ctrl + Enter` 在资源管理器中定位、`Esc` 回到应用搜索。Everything 没运行时设置里的开关会变灰，功能暂时隐藏。

## 屏幕截图

<table>
  <tr>
    <td><img src="docs/screenshots/main-pinned.png" width="440" alt="空查询：搜索框与已固定"></td>
    <td><img src="docs/screenshots/main-search.png" width="440" alt="输入关键词筛选应用、网址与文件"></td>
  </tr>
  <tr>
    <td align="center">空查询：只有搜索框与「已固定」，窗口自动收起</td>
    <td align="center">输入关键词即筛选应用与网址；装了 Everything 时首行可进全盘文件搜索</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/links-panel.png" width="440" alt="网址精灵"></td>
    <td><img src="docs/screenshots/settings.png" width="440" alt="设置中心"></td>
  </tr>
  <tr>
    <td align="center">网址精灵：分组、分类管理自定义网址</td>
    <td align="center">设置中心：热键、开机自启、搜索引擎、全盘文件搜索开关</td>
  </tr>
</table>

## 快捷键

| 快捷键                | 作用                                                                         |
| --------------------- | ---------------------------------------------------------------------------- |
| `Alt + Space`         | 唤起 / 隐藏启动器（占用时回退 `Ctrl + Alt + Space`、`Ctrl + Shift + Space`） |
| `↑` `↓` / 滚轮        | 移动选择 / 翻动列表（每格一项）                                              |
| `Page Up` `Page Down` | 翻页                                                                         |
| `Ctrl + D`            | 固定 / 取消固定当前项（最多 9 项）                                           |
| `Ctrl + 1…9`          | 直接打开第 N 个固定项                                                        |
| `Ctrl + ,`            | 打开「网址精灵」                                                             |
| `Ctrl + F`            | 进入文件搜索模式（需 Everything 常驻并在设置中开启）                         |
| `Enter`               | 打开选中项；无匹配结果时用默认搜索引擎搜索                                   |
| `Esc`                 | 逐级返回：先清空搜索框 → 再隐藏窗口；在设置中心或网址精灵中先回主窗口        |

## 环境要求

| 用途       | 要求                                                                |
| ---------- | ------------------------------------------------------------------- |
| 运行       | Windows 10 / 11 x64                                                 |
| 编译       | Rust 1.89 或更高（`edition = "2024"`），MSVC 工具链                 |
| 打包安装包 | Python 3.9+，[NSIS](https://nsis.sourceforge.io/) 3.x（`makensis`） |

## 构建

```powershell
git clone https://github.com/dcbestwords/luma.git
cd luma
cargo build --release
.\target\release\luma.exe --show
```

首次编译会先构建 CPUI、`windows` 等依赖；release 配置启用了 `opt-level = 3`、`lto = "thin"`、`codegen-units = 1`、`strip`，完整构建需要几分钟（本机 Ryzen 5 7500F 约 3–4 分钟），增量改动的构建会快很多。

跑单元测试（76 项，覆盖搜索匹配、拼音、配置解析、图标缓存解码等）：

```powershell
cargo test
```

> 仓库里的 `.cargo/config.toml` 把 crates.io 指向了国内镜像 `rsproxy.cn`，并清空了 Cargo 的 HTTP 代理。海外网络或使用其它镜像时，删掉这个文件或替换其中的 `source` 即可。

### 命令行参数

```text
luma                在后台启动（仅一个实例，重复启动会唤起已有实例）
luma --show, -s     启动并立即显示主窗口
luma --list-apps    打印已发现的应用后退出（排查「找不到某个应用」时用）
luma --help, -h     帮助
luma --version, -V  版本
```

### 运行时可观测性（可选）

两个环境变量只影响诊断，不改变默认行为：

| 变量             | 作用                                                                                                   |
| ---------------- | ------------------------------------------------------------------------------------------------------ |
| `LUMA_PROFILE=1` | 打开运行时分区计时，退出时把各阶段耗时写到 `LUMA_PROFILE_OUT`（默认系统临时目录的 `luma-profile.txt`） |
| `LUMA_MOTION=0`  | 关闭过渡动画（默认 0.12 s），用于无动画截图或对照测量                                                  |

## 打包

```powershell
python packaging\build.py                 # 编译 release 并打包
python packaging\build.py --skip-build    # 复用现有 target\release\luma.exe
python packaging\build.py --makensis "C:\Program Files (x86)\NSIS\makensis.exe"
python packaging\build.py --out-dir out   # 改输出目录，默认 dist\
```

产物（`dist\`）：

| 文件                               | 说明                                                                      |
| ---------------------------------- | ------------------------------------------------------------------------- |
| `LumaLauncher-<版本>-setup.exe`    | NSIS 安装包，安装到当前用户、无需管理员权限；卸载时可选择是否保留个人数据 |
| `LumaLauncher-<版本>-portable.zip` | 便携版，解压即用，数据保存在程序目录的 `LumaData\`，可整个文件夹拷到 U 盘 |
| `SHA256SUMS.txt`                   | 两个产物的 SHA-256                                                        |

`makensis.exe` 的查找顺序：`--makensis` 参数 → `.tools\nsis-3.11\makensis.exe`（本机沿用的便携 NSIS 目录，已被 `.gitignore` 忽略）→ `PATH`。三者都找不到时脚本会给出提示。

安装包内容由 `packaging\installer.nsi` 描述，`packaging\readme.txt` 是安装后随附的「使用说明.txt」模板。

## 数据与配置

默认位置 `%APPDATA%\Luma`（即 `C:\Users\<用户名>\AppData\Roaming\Luma`）：

| 路径          | 内容                                                                           |
| ------------- | ------------------------------------------------------------------------------ |
| `links.json`  | 网址卡片：分组、分类、标题、描述、URL                                          |
| `config.json` | 唤醒热键、默认搜索引擎、应用列表刷新间隔、全盘文件搜索开关、条目别名、隐藏条目 |
| `usage.json`  | 使用记录，用于最近使用排序                                                     |
| `icons\`      | favicon 缓存（`LMI1` 编码的 `.lmi` 文件）与抓取失败标记 `.miss`                |

若程序目录下存在 `portable.txt`（便携版自带），数据改为存放于程序目录的 `LumaData\`，不读取 `%APPDATA%`。

维护入口：「设置 → 数据 → 清除使用记录与固定…」清空使用记录与固定项；「网址精灵 → ⋯ → 重新抓取全部图标」清空 favicon 缓存重新下载；删除的卡片先进回收站，可再清空。直接删除上表中的文件同样可以回到初始状态。

## 项目结构

```text
src/
  main.rs           程序入口（Windows GUI 子系统，不弹控制台）
  lib.rs            参数解析、单实例、进入 CPUI 事件循环；--help 文案
  launcher.rs       主窗口：状态机、搜索与选择、网格与列表绘制、热键、托盘
  theme.rs          配色、尺寸与间距常量（网格列数、卡片尺寸、窗口高度）
  profile.rs        运行时分区计时（LUMA_PROFILE）
  config.rs         配置读写、搜索引擎、别名与隐藏条目
  usage.rs          使用记录与最近使用排序
  autostart.rs      开机自启（HKCU Run 键）
  settings.rs       设置中心界面
  links_panel.rs    「网址精灵」窗口
  links/
    mod.rs          网址模块对外入口
    model.rs        卡片 / 分组 / 分类数据模型
    store.rs        links.json 读写与迁移
    icons.rs        favicon 抓取、LMI1 缓存格式、后台加载线程池
    exchange.rs     与 uTools「网址精灵」data.json 备份互转（导入合并 / 替换）
  apps/
    mod.rs          应用数据模型
    windows.rs      shell:AppsFolder 枚举与 Shell 图标提取
    unix.rs         非 Windows 平台的空实现（仅保证可编译）
  files/
    mod.rs          全盘文件搜索对外入口（命中模型、扩展名图标键）
    windows.rs      Everything 原始 IPC（WM_COPYDATA 查询、回包解析、定位文件）
    other.rs        非 Windows 平台的空实现
  console.rs        GUI 子系统下的控制台输出（--help / --version 用）
build.rs            把 assets\luma.rc（图标、版本信息）编译进 exe
assets\             icon.png / icon.ico / luma.rc
packaging\          NSIS 安装脚本、打包脚本、随包说明模板
docs\screenshots\   README 截图
```

## 已知限制

- 仅支持 Windows 10 / 11；`apps\unix.rs` 只是占位实现，非 Windows 平台不能编译出可用的启动器。
- 界面按 2048×1152 @125% 缩放调校，其它分辨率与缩放下布局正常但视觉比例可能略有差异。
- 应用列表来自 `shell:AppsFolder`，个别手动解压、未注册到开始菜单的程序不会被发现；可用「网址精灵」或固定项绕过。
- favicon 取的是站点根目录的 `/favicon.ico`，没有该文件的站点会显示首字母占位图标。
- 全盘文件搜索依赖 Everything 的索引：Everything 没运行、或只索引了部分卷时，查到的范围就是它的索引范围；Luma 自己不建索引。

## 许可

MIT，见 [LICENSE](LICENSE)。
