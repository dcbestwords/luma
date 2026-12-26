//! Non-Windows stub: file search needs Everything, which only exists on Windows.

use std::time::Duration;

use super::{Availability, Search};

pub fn probe() -> Availability {
    Availability::NotRunning
}

pub fn query(_text: &str, _limit: usize, _timeout: Duration) -> Result<Search, String> {
    Err("全盘文件搜索只在 Windows 上可用".to_owned())
}

pub fn reveal(_path: &str) -> Result<(), String> {
    Err("全盘文件搜索只在 Windows 上可用".to_owned())
}