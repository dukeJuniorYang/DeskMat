//! shell 侧日志落盘：目录解析、保留淘汰、按天轮转追加与 JSON 结构化输出。
//!
//! core 层只提供 [`RetentionPolicy`] 与 [`LogFileStat`] 决策模型；
//! 文件系统读取、写入、删除均在本模块完成。订阅层以换行分隔 JSON（JSONL）
//! 写出，事件字段收纳在 `fields` 节点下，可按字段名检索过滤。

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use deskmat_core::log::{LevelFilter, LogFileStat, RetentionPolicy};
use deskmat_platform_win32::local_date;
use tracing_subscriber::fmt::layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Registry};

/// 日志文件名前缀（仅匹配 `deskmat-*.log`）。
const FILE_PREFIX: &str = "deskmat-";
/// 日志文件名后缀。
const FILE_SUFFIX: &str = ".log";

/// 解析日志目录：优先 `%LOCALAPPDATA%\DeskMat\logs`，回退 `%USERPROFILE%\DeskMat\logs`。
pub fn resolve_log_dir() -> io::Result<PathBuf> {
    let base = env::var("LOCALAPPDATA")
        .or_else(|_| env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(io::Error::other)?;
    Ok(base.join("DeskMat").join("logs"))
}

/// 读取目录内的日志文件，映射为 [`LogFileStat`]。目录不存在时返回空列表。
pub fn list_log_files(dir: &Path) -> io::Result<Vec<LogFileStat>> {
    let mut files = Vec::new();
    if !dir.exists() {
        return Ok(files);
    }

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_log_file(&name) {
            continue;
        }
        let metadata = entry.metadata()?;
        files.push(LogFileStat {
            name,
            size: metadata.len(),
            last_modified: metadata.modified()?,
        });
    }

    Ok(files)
}

/// 应用保留策略：按策略淘汰超龄 / 超上限的日志文件，返回被删除的文件名列表。
pub fn apply_retention(
    dir: &Path,
    now: SystemTime,
    policy: &RetentionPolicy,
) -> io::Result<Vec<String>> {
    let files = list_log_files(dir)?;
    let evict = policy.evict_list(&files, now);
    for name in &evict {
        fs::remove_file(dir.join(name))?;
    }
    Ok(evict)
}

fn is_log_file(name: &str) -> bool {
    name.starts_with(FILE_PREFIX) && name.ends_with(FILE_SUFFIX)
}

/// 按天轮转的文件追加句柄：跨日期时自动打开当天的新日志文件。
struct RotatingFile {
    dir: PathBuf,
    date: Option<(i32, i32, i32)>,
    file: Option<File>,
}

impl RotatingFile {
    /// 打开日志目录并打开当天文件。
    fn open(dir: PathBuf) -> io::Result<Self> {
        let mut this = Self {
            dir,
            date: None,
            file: None,
        };
        this.rotate_if_needed()?;
        Ok(this)
    }

    /// 若当前日期与句柄打开日期不同，则切换到当天文件。
    fn rotate_if_needed(&mut self) -> io::Result<()> {
        let today = local_date();
        if self.date == Some(today) {
            return Ok(());
        }

        let (year, month, day) = today;
        let name = format!("{FILE_PREFIX}{year:04}-{month:02}-{day:02}{FILE_SUFFIX}");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(name))?;
        self.file = Some(file);
        self.date = Some(today);
        Ok(())
    }

    fn current_file(&mut self) -> io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("日志文件未打开"))
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.rotate_if_needed()?;
        self.current_file()?.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// 共享可变的日志句柄，作为 tracing 的输出写入目标。
#[derive(Clone)]
struct SharedSink {
    inner: Arc<Mutex<RotatingFile>>,
}

impl SharedSink {
    fn new(inner: Arc<Mutex<RotatingFile>>) -> Self {
        Self { inner }
    }
}

impl Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        guard.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        guard.flush()
    }
}

impl MakeWriter<'_> for SharedSink {
    type Writer = SharedSink;

    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// 初始化日志落盘：建好目录、按保留策略淘汰旧日志、绑定文件写入目标。
///
/// 级别与模块过滤取自环境变量 `DESKMAT_LOG`，支持 tracing 指令语法：既可以是
/// 单个级别（如 `info`），也可以是级别叠加模块前缀指令（如
/// `info,deskmat_shell::log=debug`）；缺失、为空或非法时回退到 Info。
pub fn init_logging() -> Result<(), String> {
    let dir = resolve_log_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    apply_retention(&dir, SystemTime::now(), &RetentionPolicy::default())
        .map_err(|e| e.to_string())?;

    let sink = SharedSink::new(Arc::new(Mutex::new(
        RotatingFile::open(dir).map_err(|e| e.to_string())?,
    )));

    let filter = match env::var("DESKMAT_LOG") {
        Ok(raw) if !raw.trim().is_empty() => EnvFilter::try_new(raw.trim())
            .unwrap_or_else(|_| EnvFilter::new(LevelFilter::default().minimum().as_str())),
        _ => EnvFilter::new(LevelFilter::default().minimum().as_str()),
    };

    let subscriber = Registry::default()
        .with(layer().with_writer(sink).json())
        .with(filter);

    tracing::subscriber::set_global_default(subscriber).map_err(|e| e.to_string())?;
    Ok(())
}
