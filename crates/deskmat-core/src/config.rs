//! 配置存储端口（对应清单 D1.1 / D1.2）。
//!
//! 本模块只定义读、写与变更订阅的契约；文件持久化、schema 校验、取值范围校验、
//! 热更新通知时效分别由后续阶段（D2 / D3 / D4）接入。core 不引入序列化或文件 IO 依赖。

use crate::error::Result;

/// 一条配置变更记录：键、旧值、新值。
///
/// 旧值为 `None` 表示此前该键不存在；新值为 `None` 表示该键被移除（D1 暂不提供移除写操作）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfigChange {
    /// 发生变更的配置键。
    pub key: String,
    /// 变更前的值；此前不存在时为 `None`。
    pub old_value: Option<String>,
    /// 变更后的值；被移除时为 `None`。
    pub new_value: Option<String>,
}

impl ConfigChange {
    /// 构造一条变更记录。
    pub fn new(
        key: impl Into<String>,
        old_value: Option<String>,
        new_value: Option<String>,
    ) -> Self {
        Self {
            key: key.into(),
            old_value,
            new_value,
        }
    }
}

/// 配置变更订阅者：非阻塞地取下一条变更。
pub trait ConfigChangeSubscriber: Send {
    /// 尝试取出一条变更；无变更时立即返回 `None`（非阻塞）。
    fn try_recv(&mut self) -> Option<ConfigChange>;
}

/// 配置存储端口：读、写、订阅变化。
///
/// 业务代码只依赖本 trait；测试用内存实现，生产用文件实现，二者可互换（D1.2）。
pub trait ConfigStore: Send {
    /// 读取配置值；不存在时返回 `None`。
    fn get(&self, key: &str) -> Option<String>;

    /// 写入配置值；成功后向各订阅者推送一条变更记录。
    ///
    /// schema 合法性、取值范围校验在 D2 阶段接入；本端口不做校验。
    fn set(&mut self, key: &str, value: String) -> Result<()>;

    /// 订阅后续配置变更，返回独立的变更队列。
    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber>;
}
