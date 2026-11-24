//! 追加式修改缓冲（SPEC §5.1 的 `AddBuffer`）。
//!
//! # 为什么是「只追加」而不是「可覆写」
//!
//! 片段树里的每个 `Piece` 都是一段**不可变来源的区间引用**。原文件天然不可变
//! （只读映射），所以编辑产生的字节必须落到一个同样不可变的地方 —— 否则
//! 「撤销回退到某个旧状态」时，那段字节可能已经被后来的编辑覆写掉了。
//!
//! 只追加的代价是**空间**：删掉的字节、改写过多次的字节都还躺在缓冲里。
//! 这是有意的取舍：
//!
//! | 方案 | 撤销是否正确 | 空间 | 写入成本 |
//! |---|---|---|---|
//! | 只追加（本模块） | ✅ 旧片段永远有效 | O(总编辑量) | O(1) 追加 |
//! | 可覆写 | ❌ 覆写即毁掉旧版本 | O(当前文档) | 要记账谁还在引用 |
//! | 写时复制 | ✅ | 介于两者之间 | 要一套引用计数 |
//!
//! 侧车索引 + 未保存内容的上限由上层控制（P7 的保存、NFR-2.1 的崩溃备份）：
//! 缓冲在**保存**之后可以整体丢弃（那时文档内容 = 新文件内容，片段可全部重建成
//! `Original`）。
//!
//! # 粒度
//!
//! 一次 `insert` 调用追加一段连续字节，返回它的 `(起点, 长度)` —— 调用方拿它构造
//! `Source::Add` 的 `Piece`。**同一次事务内的多次插入会各自追加各自的区间**，
//! 不保证在缓冲里相邻（片段树的合并规则会判断它们能否合并）。

/// 追加式修改缓冲。
///
/// 内部就是一块 `Vec<u8>`：没有空洞、没有回收。`len()` 是**已追加的总字节数**，
/// 也就是下一个可用的追加偏移。
#[derive(Clone, Default)]
pub struct AddBuffer {
    data: Vec<u8>,
}

impl AddBuffer {
    /// 新建空缓冲。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已追加的总字节数（= 下一个追加偏移）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.data.len() as u64
    }

    /// 是否还没有任何追加内容。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 追加一段字节，返回它在缓冲里的起始偏移。
    ///
    /// 返回的偏移**永不复用**：同一偏移处的字节在缓冲的整个生命周期内不变。
    /// 这是「片段引用不可变来源」这条不变量在编辑侧的唯一保障。
    pub fn append(&mut self, bytes: &[u8]) -> u64 {
        let at = self.data.len() as u64;
        self.data.extend_from_slice(bytes);
        at
    }

    /// 读 `[offset, offset + len)`。越界部分被裁剪（与 `Document::read_range` 同口径）。
    ///
    /// 传给它的偏移一定来自 [`append`](Self::append) 的返回值，所以正常路径不会越界；
    /// 裁剪只是为了不 panic。
    pub fn read(&self, offset: u64, len: u32) -> &[u8] {
        let start = (offset as usize).min(self.data.len());
        let end = start.saturating_add(len as usize).min(self.data.len());
        &self.data[start..end]
    }

    /// 把 `[offset, offset + len)` 追加进 `out`。
    pub fn read_into(&self, offset: u64, len: u32, out: &mut Vec<u8>) {
        out.extend_from_slice(self.read(offset, len));
    }

    /// 缓冲自身占用的堆占用（诊断与 NFR-1.8 的内存核算用）。
    #[inline]
    pub fn memory_bytes(&self) -> usize {
        self.data.capacity()
    }

    /// 缓冲内容的一份**拷贝**（P5 的后台保存要拿它当不可变快照）。
    ///
    /// # 为什么「拷一份」就等于「快照」
    ///
    /// 本缓冲是**只追加**的：`append` 只往尾部写，任何已追加区间的字节在缓冲的整个
    /// 生命周期内不变（见模块文档与 `earlier_offsets_survive_later_appends`）。
    /// 于是拷贝天然是一份不可变快照 —— 原缓冲后来再追加，也碰不到它。
    ///
    /// # 代价
    ///
    /// 拷贝的字节数 = **已追加总量**（不是文件大小）。等长档保存时它通常只有几十
    /// 到几千字节；一次巨型粘贴之后可能是几 MB，而那正是它该占的量。
    ///
    /// 没有直接暴露 `&[u8]`：那会让调用方能借用缓冲内容，而借用期间缓冲又要可变
    /// （`append` 收 `&mut self`）—— 保存线程更不能借它，因为它活不过 `Document` 的
    /// 一次编辑。
    pub fn snapshot(&self) -> Vec<u8> {
        self.data.clone()
    }

    /// 丢弃全部内容。
    ///
    /// **只在「文档内容已经全部落到新文件里」之后调用**（P7 的保存）：
    /// 那时所有片段都被重建成 `Original`，缓冲里不再有任何被引用的字节。
    ///
    /// 提供一个显式的入口而不是让调用方 `*self = Self::new()`：这条调用点必须
    /// 在代码里可搜索 —— 「谁丢弃了所有编辑字节」是一个需要被审阅的动作。
    pub fn clear_after_save(&mut self) {
        self.data.clear();
        // 同时释放容量：保存之后通常不会再编辑同样多的内容，
        // 留着几百 MB 的空缓冲会白白占着内存（NFR-1.8）。
        self.data.shrink_to_fit();
    }
}

impl std::fmt::Debug for AddBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddBuffer")
            .field("len", &self.len())
            .field("capacity", &self.data.capacity())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_return_stable_offsets() {
        let mut b = AddBuffer::new();
        assert!(b.is_empty());
        let a = b.append(b"hello");
        let c = b.append(b" world");
        assert_eq!(a, 0);
        assert_eq!(c, 5);
        assert_eq!(b.len(), 11);
        // 偏移处的字节永不改变：这是片段能引用它的前提
        assert_eq!(b.read(a, 5), b"hello");
        assert_eq!(b.read(c, 6), b" world");
    }

    #[test]
    fn earlier_offsets_survive_later_appends() {
        let mut b = AddBuffer::new();
        let first = b.append(b"AAA");
        for _ in 0..100 {
            b.append(b"BBBBBBBB");
        }
        assert_eq!(b.read(first, 3), b"AAA", "旧内容不得被后来的追加破坏");
    }

    #[test]
    fn read_clamps_at_the_end() {
        let mut b = AddBuffer::new();
        b.append(b"abc");
        assert_eq!(b.read(0, 10), b"abc");
        assert_eq!(b.read(2, 100), b"c");
        assert_eq!(b.read(3, 1), b"", "末尾之后是空切片，不是 panic");
        assert_eq!(b.read(99, 1), b"");
    }

    #[test]
    fn read_into_appends_to_the_output() {
        let mut b = AddBuffer::new();
        let at = b.append(b"xyz");
        let mut out = Vec::from(&b"[pre]"[..]);
        b.read_into(at, 3, &mut out);
        assert_eq!(out, b"[pre]xyz");
    }

    #[test]
    fn clear_after_save_releases_everything() {
        let mut b = AddBuffer::new();
        b.append(&vec![0u8; 4096]);
        assert!(b.memory_bytes() >= 4096);
        b.clear_after_save();
        assert_eq!(b.len(), 0);
        assert!(b.is_empty());
        assert_eq!(b.memory_bytes(), 0, "保存后应当释放容量");
        // 清空之后仍然可以继续追加，偏移从 0 重新开始
        assert_eq!(b.append(b"new"), 0);
    }

    #[test]
    fn empty_append_is_a_no_op() {
        let mut b = AddBuffer::new();
        let at = b.append(b"");
        assert_eq!(at, 0);
        assert_eq!(b.len(), 0);
    }
}
