//! **阶段四 1.4（FR-2.8 后半段）**：把文档按**指定的编码 / 换行符**写出。
//!
//! # 一句话
//!
//! `text::transcode` 负责「怎么转」，本模块负责「按块读文档 → 转 → 写临时文件 →
//! 落盘 → 原子替换」，以及进度与取消。它是**唯一**一条「改变文件编码」的写路径。
//!
//! # 为什么它必须**永远是全量重写**（这是本项的核心判据）
//!
//! 等长原位写的前提是「文件里那几个字节的位置与原文逐字节对应」（见 `core::save`
//! 的模块文档）。一旦换编码，**每一个字节的含义都变了**：`é` 在 UTF-8 是 `C3 A9`
//! 两字节、在 Latin-1 是 `E9` 一字节；整个文件的长度与偏移在转码后完全不成立。
//! 所以：
//!
//! > **转换档没有「原位写」这个选项。** 它不判档，直接走全量重写。
//!
//! 这条不是优化取舍，是正确性：原位写会把「目标编码的字节」写进「源编码的偏移」，
//! 得到一个两种编码混在一起的文件。判据见
//! `converted_save_never_produces_a_mixed_encoding_file`。
//!
//! # 一个**必须如实说明**的语义决定：转换保存**不接管文档**
//!
//! 「另存为并且换编码」听起来应该让编辑器接着编辑那个新文件。**本实现不做这件事**，
//! 理由是可证伪的：
//!
//! - `Document` 里的字节是**源编码**的（打开时是什么就是什么，编辑只往 `AddBuffer`
//!   追加 UTF-8 片段）。转换保存写出的是**目标编码**的字节，两者不再一致。
//! - 若把 `Document::path()` 改到目标文件，下一次 `Ctrl+S` 就会把**源编码**的
//!   内存内容写回**目标编码**的文件 —— 得到一个坏文件。
//! - 要做到「接着编辑」，必须在保存后**重新打开**目标文件（重新做编码识别、重排首屏、
//!   重建索引），那是另一条完整路径，不属于「另存为」这一件事。
//!
//! 所以本模块的语义是**导出（export）**：写出目标文件，文档仍指向原文件、仍是它
//! 原来的编码。状态栏与 `--json` 都如实说明这一点（见 [`ConvertReport::notice`]）。
//! 用户要接着编辑导出结果，重新打开它即可 —— 那条路径本来就是「打开任意文件」。
//!
//! # 峰值内存与文件大小无关
//!
//! 读一块（[`CONVERT_READ_CHUNK`] = 1 MiB）→ 转 → 写一块，缓冲复用。与
//! `core::save` 的全量重写同一条纪律：任何时刻手上的字节是「一块」，不是「整份」。
//! 于是「1 GiB 文件导出成 UTF-16」的峰值额外内存是几 MiB，而不是 2 GiB。

use std::path::{Path, PathBuf};

use projectdocs_core::save::sys::{flush_to_disk, free_space, replace_file, ReplaceMode};
use projectdocs_core::{Document, SaveError};
use projectdocs_text::eol::{Basic, Eol};
use projectdocs_text::transcode::Target;
use projectdocs_text::{Converter, Encoding};

pub use projectdocs_core::save::CancelFlag;

/// 一次读取 / 写入的块大小。
///
/// 1 MiB：够大（一次系统调用摊薄）又够小（取消延迟与峰值内存）。与 `core::save`
/// 的 `WRITE_CHUNK`（4 MiB）不同是**有意的**：那边是纯拷贝，这边每字节还要过一次
/// 转码，块小一点让「按 Esc 之后多久真的停」更短。
pub const CONVERT_READ_CHUNK: u32 = 1024 * 1024;

/// 一次转换导出的结果（给人读的 `Display` 与给测试的字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertReport {
    /// 源编码。
    pub from: Encoding,
    /// 目标编码。
    pub to: Encoding,
    /// 目标换行（`None` = 没改）。
    pub eol: Option<Basic>,
    /// 读了多少字节（= 文档长度）。
    pub bytes_read: u64,
    /// 写出了多少字节（转码后可能与读入不同）。
    pub bytes_written: u64,
    /// 因为目标编码表示不了而被替换掉的字符数（Latin-1 专属）。
    pub replaced: u64,
    /// 原子替换用了哪条 API。
    pub replace_mode: ReplaceMode,
    /// 耗时（µs）。
    pub elapsed_us: u64,
}

impl ConvertReport {
    /// 状态栏那一句话（如实说明「这是导出、原文档还没变」）。
    pub fn notice(&self) -> String {
        let eol = match self.eol {
            Some(b) => format!(" · {}", b.name()),
            None => String::new(),
        };
        let lossy = if self.replaced > 0 {
            format!("，{} 个字符无法表示已替换", self.replaced)
        } else {
            String::new()
        };
        format!(
            "已导出为 {}{eol}{lossy}（原文档未被接管，仍指向原文件）",
            self.to.name()
        )
    }
}

/// 文档当前的编码 —— 由调用方给（`app` 持有 `FileConformance.encoding`）。
///
/// # 为什么不是一个「路径 → 编码」的全局表
///
/// 本项目在阶段三吃过一次全局状态导致测试互相污染的亏（`9c4cbda`：142 处全局访问
/// 只有 32 处加锁）。编码是**打开那一刻就确定、跟着文档走**的事实，把它塞进一张
/// 进程级表等于再造一个「谁是权威」的问题。传参让它只有一处来源：`Buffer` 自己。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceFormat {
    /// 源编码。
    pub encoding: Encoding,
    /// 源换行（只用于「目标没指定换行时」如实报出，不参与转换）。
    pub eol: Eol,
}

/// 把 `doc` 按 `target` 转码后写到 `dest`。
///
/// # 语义
///
/// - **永远是全量重写**（临时文件 + 原子替换），不做原位写。
/// - **不改 `doc` 的任何状态**（路径、dirty、撤销栈都不动）—— 理由见模块文档。
/// - 目标已存在 → 覆盖（调用方负责「是否允许覆盖」；CLI 的 `--save-as` 就是覆盖语义）。
///
/// # 参数
///
/// - `source`：文档的源格式（编码是转码的输入，换行只用于报告）。
/// - `cancel`：每一块之前检查一次，命中就删临时文件并返回 [`SaveError::Cancelled`]。
/// - `progress`：每读完一块调一次，`(done, total)` 都是**源字节**口径。
///
/// # 为什么进度按源字节而不是目标字节
///
/// 目标字节数在转码完成前**不知道**（换编码会改变长度）。用源字节做分母，进度条
/// 单调、可预测；「写了多少目标字节」放在 [`ConvertReport`] 里如实报。
pub fn export_converted(
    doc: &mut Document,
    dest: &Path,
    source: SourceFormat,
    target: Target,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ConvertReport, SaveError> {
    let converter = Converter::new(source.encoding, target).map_err(|e| SaveError::Io {
        step: "准备转码",
        path: dest.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    export_inner(
        doc,
        dest,
        source,
        target.encoding,
        target.eol,
        cancel,
        progress,
        Some(converter),
    )
}

/// **`--save-as` 统一成导出之后的无转换档**：把文档字节**原样**写到 `dest`。
///
/// # 为什么不直接 `std::fs::copy`
///
/// 导出的是**文档**，不是那个文件。命令行路径上两者眼下等价（打开后没有任何编辑），
/// 但把「导出文档」写成一次文件复制，就再也接不上「文档被改过」的情形了 —— 那是
/// 一个静默的错误来源。这里走同一条「读文档 → 写临时文件 → 原子替换」的流式路径，
/// 只是不过转码器，字节逐个照抄（非法 UTF-8 也照抄，不做 U+FFFD 替换）。
pub fn export_verbatim(
    doc: &mut Document,
    dest: &Path,
    source: SourceFormat,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ConvertReport, SaveError> {
    export_inner(
        doc, dest, source, source.encoding, None, cancel, progress, None,
    )
}

/// 导出的唯一实现：转码档把 `converter` 传 `Some`，无转换档传 `None`。
#[allow(clippy::too_many_arguments)]
fn export_inner(
    doc: &mut Document,
    dest: &Path,
    source: SourceFormat,
    to: Encoding,
    eol: Option<Basic>,
    cancel: &CancelFlag,
    progress: &mut dyn FnMut(u64, u64),
    mut converter: Option<Converter>,
) -> Result<ConvertReport, SaveError> {
    let started = std::time::Instant::now();

    let total = doc.len();
    // ── 空间预检 ────────────────────────────────────────────────────────
    //
    // 目标编码最坏情况下比源大：UTF-8 → UTF-16 是 ×2（emoji 的代理对仍是 ×2），
    // Latin-1 → UTF-8 是 ×2。按 ×4 预检，宁可多要一点空间，也不要写到一半才发现
    // 不够（需求：全量重写前检查、说明差多少）。
    let need = total.saturating_mul(4).saturating_add(16);
    if let Ok(Some(space)) = free_space(dest) {
        if need > space.free {
            return Err(SaveError::NoSpace {
                need,
                free: space.free,
                path: dest.display().to_string(),
            });
        }
    }

    // ── 临时文件（与目标同目录，原子替换的前提）──────────────────────────
    let tmp = tmp_path_for(dest);
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::File::create(&tmp).map_err(|e| SaveError::Io {
        step: "创建临时文件",
        path: tmp.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;

    // ── 逐块转码写出 ────────────────────────────────────────────────────
    let mut read = 0u64;
    let mut written = 0u64;
    let mut out: Vec<u8> = Vec::with_capacity(CONVERT_READ_CHUNK as usize * 2 + 16);
    while read < total {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(SaveError::Cancelled);
        }
        let want = CONVERT_READ_CHUNK.min(u32::try_from(total - read).unwrap_or(u32::MAX));
        let chunk = doc.read_range(read, want).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            SaveError::Io {
                step: "读取文档字节",
                path: dest.display().to_string(),
                source: std::io::Error::other(e.to_string()),
            }
        })?;
        if chunk.is_empty() {
            break;
        }
        read += chunk.len() as u64;
        out.clear();
        match converter.as_mut() {
            Some(c) => c.push(&chunk, &mut out),
            None => out.extend_from_slice(&chunk),
        }
        write_all(&mut file, &out, &tmp, dest)?;
        written += out.len() as u64;
        progress(read, total);
    }
    // 冲干净尾部状态（半个字符 / 挂着的 `\r` / 编码器 carry-over）。
    //
    // 空文档也会走到这里：目标带 BOM 时 `finish` 写出 BOM（一个合法的空文件）——
    // 所以**不能**用「`read == 0` 就跳过」来省这一步。
    if let Some(c) = converter.as_mut() {
        out.clear();
        c.finish(&mut out);
        if !out.is_empty() {
            write_all(&mut file, &out, &tmp, dest)?;
            written += out.len() as u64;
        }
    }
    let replaced = converter.as_ref().map(Converter::replaced).unwrap_or(0);

    // ── 落盘 + 原子替换 ─────────────────────────────────────────────────
    flush_to_disk(&file, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "落盘（FlushFileBuffers）",
            path: tmp.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })?;
    drop(file);
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = std::fs::remove_file(&tmp);
        return Err(SaveError::Cancelled);
    }
    let replace_mode = replace_file(dest, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "原子替换",
            path: dest.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })?;

    Ok(ConvertReport {
        from: source.encoding,
        to,
        eol,
        bytes_read: read,
        bytes_written: written,
        replaced,
        replace_mode,
        elapsed_us: started.elapsed().as_micros() as u64,
    })
}

/// 把**一份已在内存里的字节**原子写回 `dest`（ROADMAP 切片 B：跨文件替换用）。
///
/// # 为什么它属于本模块（而不是 `ws_replace` 自己写一份）
///
/// 「临时文件 + `FlushFileBuffers` + `ReplaceFileW`」是分层保存的**全量重写档**，
/// 它已经在这里（[`export_inner`]）与 `core::save` 里各有一份同形状的实现。跨文件
/// 替换的内容长度必然变化（等长替换也可能被更长的替换串打破），所以它只能走全量
/// 重写档；把这一段再抄一遍会给「取消后目标不变」「失败不留临时文件」两条纪律
/// 制造第二处可能与主路径分叉的实现。
///
/// 因此这里复用**同一批**底层调用（[`free_space`] / [`flush_to_disk`] /
/// [`replace_file`] / [`tmp_path_for`]），只是字节来源从 `Document` 换成一段切片。
/// 它**不接管任何文档**（这里根本没有文档），语义上等价于「导出」：目标被替换，
/// 内存里的东西不变。
///
/// # 取消与失败
///
/// 与 [`export_inner`] 同一条：取消只会在**替换之前**发生，命中就删临时文件并返回
/// [`SaveError::Cancelled`]；任何失败路径上 `dest` 一个字节都没变 —— 于是
/// 「失败会不会写了一半」这个问题只有一个答案：不会。
pub fn write_bytes_atomic(
    dest: &Path,
    bytes: &[u8],
    cancel: &CancelFlag,
) -> Result<ReplaceMode, SaveError> {
    use std::sync::atomic::Ordering;
    if cancel.load(Ordering::Relaxed) {
        return Err(SaveError::Cancelled);
    }
    // 空间预检：内容整份在内存里，要的字节数就是 `bytes.len()`（不是 ×4 ——
    // 这里不做编码转换，写出去多少就是多少）。
    let need = bytes.len() as u64;
    if let Ok(Some(space)) = free_space(dest) {
        if need > space.free {
            return Err(SaveError::NoSpace {
                need,
                free: space.free,
                path: dest.display().to_string(),
            });
        }
    }
    let tmp = tmp_path_for(dest);
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::File::create(&tmp).map_err(|e| SaveError::Io {
        step: "创建临时文件",
        path: tmp.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    write_all(&mut file, bytes, &tmp, dest)?;
    flush_to_disk(&file, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "落盘（FlushFileBuffers）",
            path: tmp.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })?;
    drop(file);
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&tmp);
        return Err(SaveError::Cancelled);
    }
    replace_file(dest, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "原子替换",
            path: dest.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })
}

/// 写一块，失败时清理临时文件。
fn write_all(file: &mut std::fs::File, bytes: &[u8], tmp: &Path, dest: &Path) -> Result<(), SaveError> {
    use std::io::Write;
    file.write_all(bytes).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        SaveError::Io {
            step: "写临时文件",
            path: dest.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })
}

/// 临时文件：与目标同目录、带 pid（跨卷 rename 不原子）。
fn tmp_path_for(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(format!(".pdconv.{}", std::process::id()));
    target.with_file_name(name)
}

#[cfg(test)]
mod tests;
