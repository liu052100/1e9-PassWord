//! 分组共享的公共类型。
use serde::{Deserialize, Serialize};

/// 成员权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 只读。
    Read,
    /// 可编辑条目。
    Edit,
}
