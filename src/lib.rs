//! Luma Launcher — a resident, keyboard-first desktop launcher built on Rust and CPUI.

mod apps;
mod autostart;
mod config;
pub mod console;
mod files;
mod launcher;
mod links;
mod links_panel;
mod profile;
mod settings;
mod theme;
mod usage;

use cpui_desktop::{Acquired, SingleInstance};

pub use launcher::{APP_ID, APP_NAME, Launcher};

const HELP: &str = "\
Luma 启动器 — 常驻后台的键盘优先应用启动器

用法:
  luma                 在后台启动（仅运行一个实例）
  luma --show, -s      启动并立即显示启动器窗口
  luma --list-apps     打印已发现的应用后退出（诊断用）
  luma --files 关键词  用 Everything 全盘搜文件并打印结果后退出（诊断用）
  luma --help, -h      显示本帮助
  luma --version, -V   显示版本

快捷键:
  Alt + Space          唤起 / 隐藏启动器（被占用时依次回退到
                       Ctrl + Alt + Space、Ctrl + Shift + Space）
  Ctrl + ,             打开「网址精灵」管理自定义网址（主窗口内）
  ↑ / ↓                移动选择
  鼠标滚轮             上下翻动结果列表（每格移动一项）
  Page Up / Page Down  翻页
  Ctrl + D             固定 / 取消固定当前项（最多 9 项）
  Ctrl + 1…9           直接打开第 N 个固定项
  Enter                打开选中的应用、网址或设置；无匹配结果时用默认
                       搜索引擎搜索查询词
  Esc                  逐级返回：先清空搜索框，再隐藏窗口；在设置中心或
                       「网址精灵」中先返回主窗口，在对话框或编辑状态中先
                       退出该层

主窗口搜索框右侧的齿轮按钮打开设置中心：录制唤醒热键、开机自启、搜索引擎、
条目别名与隐藏，以及清除使用记录和固定项。

发现的应用来自系统应用目录；输入名称、英文名、拼音或首字母即可筛选。
「网址精灵」中添加的网址会像应用一样出现在列表中，也可通过名称、关键词或域名搜索。
输入「显示」「蓝牙」「默认应用」等关键词可直接打开 Windows 系统设置页。
没有匹配结果且已输入查询时，列表只显示一行「用 必应 搜索 “关键词”」，
按 Enter 或点击即用默认浏览器打开（搜索引擎可在设置中心切换），不计入使用记录。
空查询只显示搜索框与已固定的条目，没有固定项时窗口保持紧凑；有查询时命中项
按匹配程度排序，同等匹配下最近使用的靠前（使用记录保存在 Luma/usage.json 中）。
拖动窗口顶部的空白区域可以移动主窗口和「网址精灵」窗口。
自定义网址保存在用户配置目录的 Luma/links.json 中，设置保存在 Luma/config.json 中。
若程序所在目录存在 portable.txt（便携版），数据改为保存在程序目录的 LumaData 中。
";

/// Parses CLI arguments, enforces the single running instance and enters the CPUI event loop.
pub fn main_entry() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // The binary uses the Windows GUI subsystem, so nothing is printed unless a console is
    // attached. Only the arguments that print and exit get one; the resident instance must stay
    // detached, otherwise closing the terminal would terminate it.
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--list-apps" | "--files" | "--help" | "-h" | "--version" | "-V"))
    {
        console::attach_console_for_output();
    }

    let mut show_on_start = false;
    let mut position = 0;
    while position < args.len() {
        let arg = &args[position];
        match arg.as_str() {
            "--show" | "-s" => show_on_start = true,
            "--list-apps" => {
                list_apps()?;
                return Ok(());
            }
            "--files" => {
                // Everything after the flag is the query, so `--files foo bar` searches "foo bar".
                search_files(&args[position + 1..].join(" "))?;
                return Ok(());
            }
            "--help" | "-h" => {
                console::out(HELP);
                return Ok(());
            }
            "--version" | "-V" => {
                console::out(&format!("luma {}\n", env!("CARGO_PKG_VERSION")));
                return Ok(());
            }
            // Extra arguments on later launches (for example a shortcut target or a file manager
            // passing a path) simply summon the running instance.
            _ => {}
        }
        position += 1;
    }

    let instance = match SingleInstance::acquire(APP_ID) {
        Ok(Acquired::Held(instance)) => Some(instance),
        // Another Luma is running and has been asked to show itself.
        Ok(Acquired::Forwarded) => return Ok(()),
        Err(error) => {
            console::err(&format!("luma: 单实例检查失败（{error}），仍继续启动。"));
            None
        }
    };

    launcher::run(instance, show_on_start).map_err(Into::into)
}

fn list_apps() -> Result<(), String> {
    let apps = apps::scan_installed_apps()?;
    let mut text = format!("共发现 {} 个应用：\n", apps.len());
    for (index, app) in apps.iter().enumerate() {
        text.push_str(&format!(
            "{:>4}. {}  ->  {}\n",
            index + 1,
            app.name,
            app.launch_target
        ));
    }
    console::out(&text);
    Ok(())
}

/// Diagnostic entry point for the file search: proves the Everything IPC path end to end and
/// reports the round-trip cost the Files screen will pay per keystroke.
fn search_files(query: &str) -> Result<(), String> {
    if query.trim().is_empty() {
        return Err("用法：luma --files 关键词".to_owned());
    }
    let availability = files::probe();
    if availability != files::Availability::Ready {
        return Err("未检测到正在运行的 Everything".to_owned());
    }
    let limit = 40;
    let search = files::query(query, limit, files::DEFAULT_TIMEOUT)?;
    let mut text = format!(
        "“{query}” 命中 {} 项（Everything 报告 {} 项，取前 {limit} 项），IPC 往返 {:.1} ms：\n",
        search.hits.len(),
        search.total,
        search.elapsed.as_secs_f64() * 1000.0
    );
    for (index, hit) in search.hits.iter().enumerate() {
        let kind = if hit.is_dir { "dir " } else { "file" };
        text.push_str(&format!("{:>4}. [{kind}] {}\n", index + 1, hit.path));
    }
    console::out(&text);
    Ok(())
}
