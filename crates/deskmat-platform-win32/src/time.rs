//! 本地日期时间的 Win32 查询。

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

/// 返回本地日期，依次为年、月（1–12）、日（1–31）。
///
/// 用于日志文件按天命名；跨午夜的轮转由 shell 层在写入时判断。
#[allow(unsafe_code)]
pub fn local_date() -> (i32, i32, i32) {
    // SAFETY: `GetLocalTime` 返回已填充的 SYSTEMTIME，不持有跨调用指针。
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    (st.wYear as i32, st.wMonth as i32, st.wDay as i32)
}
