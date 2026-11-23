//! 跨模块的标识与偏移类型。
//!
//! # 铁律（SPEC §5.3）
//!
//! 文件偏移、长度、行号**一律 `u64`**，`usize` 不得出现在跨模块接口里。
//! 理由不是洁癖：1 TB 文件（1,099,511,627,777 字节）截断到 32 位变成 **1**，
//! 而 32 位平台上 `usize` 同样是 32 位。用 `u64` 让「平台位数」不再是正确性变量。
//!
//! 唯一的例外是**单片长度** `u32`（每个片段上限 4 GiB，超出自动拆分），
//! 它出现在 [`crate`] 之外的 `Piece` 结构里，所以不在本模块定义。

/// 文件内字节偏移。全系统统一 `u64`。
pub type ByteOffset = u64;

/// 行号（0 基）。
pub type LineNo = u64;

/// 文档/缓冲区标识。
///
/// 只在 debug 断言里使用，因此没有任何公开的访问器 —— 它的存在意义是让
/// 「把行号当做了缓冲区号」这类错误在类型层面无法通过编译，而不是运行时做运算。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BufferId(u32);

impl BufferId {
    /// 构造一个缓冲区标识。
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// 取出原始值。**仅**供 debug 断言与日志使用。
    #[cfg(debug_assertions)]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl core::fmt::Debug for BufferId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "BufferId({})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u64_offsets_do_not_truncate_tb_files() {
        // 1 TB 文件大小必须原样保真（SPEC 附录 A 的实测反例）。
        let one_tb: ByteOffset = 1_099_511_627_777;
        assert_eq!(one_tb, 1_099_511_627_777u64);
        assert!(one_tb > u32::MAX as ByteOffset);
    }

    #[test]
    fn buffer_id_is_copy_and_distinct_in_debug() {
        let a = BufferId::new(7);
        let b = a;
        assert_eq!(a, b);
        assert_eq!(format!("{a:?}"), "BufferId(7)");
    }
}
