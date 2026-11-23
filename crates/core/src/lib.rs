//! ProjectDocs 核心基础设施。
//!
//! 本 crate 目前只有三件东西，但都是全系统其余部分要共用、且必须**一次定死**的约定：
//!
//! - [`ids`]：跨模块的偏移/行号类型。全系统统一 `u64`，禁止 `usize` 出现在跨模块接口（SPEC §5.3）。
//! - [`trace`]：零依赖的启动耗时记录器，`--startuptime` 的数据来源（SPEC §11「贯穿全程」）。
//! - [`error`]：手写的 `CoreError`。刻意不引 `thiserror`，因为启动路径要付每一个依赖的代价。
//!
//! R0 阶段这里**故意不实现** Document / PieceTree / LineIndex —— 那些属于 R1 及之后。

pub mod error;
pub mod ids;
pub mod trace;

pub use error::CoreError;
pub use ids::{BufferId, ByteOffset, LineNo};
pub use trace::StartupTrace;
