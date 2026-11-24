//! 把 Windows 应用清单、图标与版本资源嵌进 `editor.exe`。
//!
//! # 为什么需要这个构建脚本
//!
//! 没有它，`editor.exe` 是一个「裸」PE 文件：没有清单 → 系统对它做启发式
//! 判断（可能误判为需要提权）；没有图标 → 资源管理器里显示白色默认图标；
//! 没有版本资源 → 文件属性里「发布者」「文件版本」全是空的。
//!
//! 这些都是**资源**，不是代码，所以只能在链接阶段嵌入。`build.rs` 是
//! cargo 提供的唯一挂点。
//!
//! # 约束（NFR-4.1：零 C 依赖 / 零第三方依赖）
//!
//! 常见的做法是引 `winres` 或 `embed-resource` crate —— 两者都要额外依赖，
//! 且 `embed-resource` 会在构建时调用外部 `rc.exe`。这里改成**自己写 .res
//! 二进制格式**（它简单到可以手写），再用 `rustc-link-arg` 把它交给链接器。
//!
//! # 平台
//!
//! 只在 Windows + MSVC 目标上做这些事；其它平台（含 GNU 工具链）整个函数
//! 直接返回，不产生任何链接参数 —— 所以非 Windows 构建的行为与本脚本
//! 引入前完全一致。
//!
//! # 启动性能
//!
//! 嵌入资源**不影响**启动：加载器不解析 RT_MANIFEST 之外的资源，而清单
//! 本身是系统在创建进程时读的，与 `main` 里的计时起点无关
//! （`proc_start` 仍然是 `main` 的第一条语句，见 main.rs）。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    // 只在 Windows MSVC 上嵌入资源。其它情况只声明重跑条件，什么都不做。
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("editor.manifest");
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons/app/app.ico");

    // 清单/图标改了要重跑（否则改了不生效，正是那种最难查的「为什么没变化」）。
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");

    let is_msvc_windows = target_os == "windows" && target_env == "msvc";
    // `cargo:rustc-link-arg` 是给「最终二进制」的；在 build script 里它只对
    // 本包的可执行目标生效（benches 有自己的清单/资源，不受影响）。
    if !is_msvc_windows {
        return;
    }

    // 版本号：直接取 workspace 的版本（`0.1.0` → `0.1.0.0`）。
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR 未设置"));
    let res_path = out_dir.join("editor.res");

    match build_resource(&manifest, &icon, &version) {
        Ok(bytes) => {
            if let Err(e) = fs::write(&res_path, &bytes) {
                panic!("写 {res_path:?} 失败：{e}");
            }
            // 交给链接器。`/MANIFEST:NO` + 我们自己的 RT_MANIFEST 资源：
            // 否则 link.exe 会**再**合成一个清单，两者冲突时以合成的为准，
            // 我们写的 asInvoker 声明就会被无声覆盖（这正是要避免的语义漂移）。
            println!("cargo:rustc-link-arg={}", res_path.display());
            println!("cargo:rustc-link-arg=/MANIFEST:NO");
        }
        Err(e) => {
            // 资源是「锦上添花」，不该让整个构建挂掉 —— 但必须**大声**说出来，
            // 否则人们会以为嵌进去了（静默失败的资源嵌入是最坏的形态）。
            println!("cargo:warning=嵌入 Windows 资源失败（程序仍可构建，但没有图标/清单）：{e}");
        }
    }
}

/// 组装完整的 `.res` 文件：RT_MANIFEST + RT_GROUP_ICON + RT_ICON*n + RT_VERSION。
fn build_resource(manifest: &Path, icon: &Path, version: &str) -> Result<Vec<u8>, String> {
    let manifest_bytes = fs::read(manifest).map_err(|e| format!("读清单失败：{e}"))?;
    let icon_bytes = fs::read(icon).map_err(|e| format!("读图标失败：{e}"))?;
    let ico = parse_ico(&icon_bytes)?;

    let mut out = Vec::with_capacity(manifest_bytes.len() + icon_bytes.len() + 1024);

    // ── 1. RT_MANIFEST（1）。ID 必须为 1：这是「应用清单」的约定 ID。 ──
    // 语言用 0x0409（en-US，中性回退）。
    write_res_entry(&mut out, 1, 1, 0x0409, &manifest_bytes);

    // ── 2. RT_GROUP_ICON（14）+ RT_ICON（3） ──
    // 组图标是一张目录：每个尺寸一条 14 字节记录，指向一个 RT_ICON 条目。
    // RT_ICON 的 ID 从 1 开始顺序编号（组图标的声明的 ID 与之对应）。
    let group_id: u16 = 1;
    let mut group = Vec::with_capacity(6 + ico.len() * 14);
    // GRPICONDIR 头：reserved=0, type=1(icon), count
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(ico.len() as u16).to_le_bytes());

    for (i, entry) in ico.iter().enumerate() {
        let id = (i + 1) as u16;
        // GRPICONDIRENTRY：与 ICONDIRENTRY 相同，只把 4 字节 offset 换成 2 字节 id。
        group.push(entry.width);
        group.push(entry.height);
        group.push(entry.color_count);
        group.push(0); // reserved
        group.extend_from_slice(&entry.planes.to_le_bytes());
        group.extend_from_slice(&entry.bit_count.to_le_bytes());
        group.extend_from_slice(&entry.bytes_len.to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());

        write_res_entry(&mut out, 3, id, 0x0409, entry.data);
    }
    write_res_entry(&mut out, 14, group_id, 0x0409, &group);

    // ── 3. RT_VERSION（16）：文件属性里「产品名 / 文件版本 / 发布者」的来源 ──
    let ver = build_version_info(version);
    write_res_entry(&mut out, 16, 1, 0x0409, &ver);

    Ok(out)
}

/// 一个 ICO 目录项。
struct IcoEntry<'a> {
    width: u8,
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    bytes_len: u32,
    data: &'a [u8],
}

/// 解析 `.ico`：拆出每个图像。格式本身很简单（ICONDIR + n×ICONDIRENTRY + 数据）。
fn parse_ico(bytes: &[u8]) -> Result<Vec<IcoEntry<'_>>, String> {
    if bytes.len() < 6 {
        return Err("ICO 文件过短".into());
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if reserved != 0 || kind != 1 {
        return Err(format!("不是 ICO 格式（reserved={reserved}, type={kind}）"));
    }
    if bytes.len() < 6 + count * 16 {
        return Err("ICO 目录被截断".into());
    }

    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let b = &bytes[6 + i * 16..6 + i * 16 + 16];
        let bytes_len = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        let offset = u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as usize;
        let end = offset
            .checked_add(bytes_len as usize)
            .ok_or("ICO 数据偏移溢出")?;
        if end > bytes.len() {
            return Err(format!("ICO 第 {i} 项越界（{offset}+{bytes_len} > {}）", bytes.len()));
        }
        entries.push(IcoEntry {
            width: b[0],
            height: b[1],
            color_count: b[2],
            planes: u16::from_le_bytes([b[4], b[5]]),
            bit_count: u16::from_le_bytes([b[6], b[7]]),
            bytes_len,
            data: &bytes[offset..end],
        });
    }
    Ok(entries)
}

/// 把一个资源条目写进 `.res`。
///
/// `.res` 是 **rc.exe 的中间格式**（不是文档里那张理想化的结构图），
/// 它的真实布局是「**两层头部**」，这一点最容易写错（我第一版就错了）：
///
/// ```text
/// ── 外层头部（32 字节，恒为空）──────────────────────────
/// DWORD DataSize    = 0        ← 恒 0，真实长度在内层
/// DWORD HeaderSize  = 32
/// DWORD Type        = 0x0000FFFF
/// DWORD Name        = 0x0000FFFF
/// DWORD DataVersion = 0
/// DWORD Flags/Lang  = 0        ← 注意：DWORD 打包，低 16 位 Flags、高 16 位 Lang
/// DWORD Version     = 0
/// DWORD Characts    = 0
/// ── 内层头部（32 字节，真正的元数据）────────────────────
/// DWORD DataSize    = 实际数据字节数
/// DWORD HeaderSize  = 32
/// DWORD Type        = 0xFFFF | (类型 << 16)
/// DWORD Name        = 0xFFFF | (名字 << 16)
/// DWORD DataVersion = 0
/// DWORD Flags/Lang  = Flags | (Lang << 16)
/// DWORD Version     = 0
/// DWORD Characts    = 0
/// ── 数据 ──────────────────────────────────────────────
/// BYTE Data[DataSize]   （之后补齐到 4 字节边界）
/// ```
///
/// 证据是 `rc.exe` 的输出本身：拿一个最简 `.rc`（`1 24 "x.manifest"`）编出来的
/// `.res`，前 64 字节正是上表两个头部，数据从偏移 **64** 开始。
/// 我最初的实现只写了内层头部（数据从 32 开始），`link.exe` 直接报
/// `LNK1136: 无效或损坏的文件` —— 因为外层头部才是它用来定位条目的索引项。
///
/// Flags 用 `0x0030`（MOVEABLE|PURE）与 rc.exe 一致；`0x1030` 里多出的
/// `PRELOAD` 位 rc.exe 不设，这里跟随它的做法。
fn write_res_entry(out: &mut Vec<u8>, kind: u16, name: u16, lang: u16, data: &[u8]) {
    let data_size = data.len() as u32;

    // ── 外层头部：空的索引项 ──
    out.extend_from_slice(&0u32.to_le_bytes()); // DataSize = 0
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0x0000_FFFFu32.to_le_bytes()); // Type：空
    out.extend_from_slice(&0x0000_FFFFu32.to_le_bytes()); // Name：空
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0u32.to_le_bytes()); // Flags/Lang：空
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    // ── 内层头部：真正的元数据 ──
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&(0xFFFFu32 | ((kind as u32) << 16)).to_le_bytes());
    out.extend_from_slice(&(0xFFFFu32 | ((name as u32) << 16)).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    // Flags 与 Lang 打包在同一个 DWORD：低 16 位 Flags，高 16 位 Lang。
    let flags_lang = 0x0030u32 | ((lang as u32) << 16);
    out.extend_from_slice(&flags_lang.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    debug_assert_eq!(out.len() % 4, 0, "两个头部必须是 64 字节且 4 字节对齐");
    out.extend_from_slice(data);
    // 条目之间按 4 字节对齐（只补数据之后的尾巴，不影响 DataSize）。
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// 构造 RT_VERSION 资源（`VS_VERSIONINFO`）。
///
/// 结构是一棵树：VS_VERSIONINFO → VS_FIXEDFILEINFO + StringFileInfo → StringTable → String。
/// 每个节点都是「长度(u16) + 值长度(u16) + 类型(u16) + 键名(UTF-16, 以 0 结尾) + 值 + 对齐」。
fn build_version_info(version: &str) -> Vec<u8> {
    // `0.1.0` → 四段 (0, 1, 0, 0)
    let mut parts = version.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    let (a, b, c, d) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    let ms: u32 = ((a as u32) << 16) | b as u32;
    let ls: u32 = ((c as u32) << 16) | d as u32;
    let dotted = format!("{a}.{b}.{c}.{d}");

    // ── VS_FIXEDFILEINFO（52 字节） ──
    let mut fixed = Vec::with_capacity(52);
    fixed.extend_from_slice(&0xFE_EF_04_BDu32.to_le_bytes()); // dwSignature
    fixed.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwFileVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwFileVersionLS
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwProductVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwProductVersionLS
    fixed.extend_from_slice(&0x3Fu32.to_le_bytes()); // dwFileFlagsMask
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
    fixed.extend_from_slice(&0x0004_0004u32.to_le_bytes()); // dwFileOS = VOS_NT_WINDOWS32
    fixed.extend_from_slice(&1u32.to_le_bytes()); // dwFileType = VFT_APP
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileSubtype
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateMS
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileDateLS
    debug_assert_eq!(fixed.len(), 52);

    // ── StringTable ──
    // 公司名刻意用 ProjectDocs 而不是个人：SmartScreen/UAC 里显示的就是它。
    let strings: [(&str, String); 8] = [
        ("CompanyName", "ProjectDocs".to_string()),
        ("FileDescription", "ProjectDocs 文本编辑器".to_string()),
        ("FileVersion", dotted.clone()),
        ("InternalName", "editor".to_string()),
        ("OriginalFilename", "editor.exe".to_string()),
        ("ProductName", "ProjectDocs".to_string()),
        ("ProductVersion", dotted.clone()),
        ("LegalCopyright", "MIT OR Apache-2.0".to_string()),
    ];

    let mut table = Vec::new();
    for (key, val) in &strings {
        let mut s = Vec::new();
        s.extend_from_slice(&0u16.to_le_bytes()); // wLength（稍后回填）
        s.extend_from_slice(&((val.encode_utf16().count() as u16 + 1) * 2).to_le_bytes()); // wValueLength（含结尾 0）
        s.extend_from_slice(&1u16.to_le_bytes()); // wType = 1（文本）
        push_utf16z(&mut s, key);
        pad4(&mut s);
        push_utf16z(&mut s, val);
        pad4(&mut s);
        set_node_len(&mut s);
        table.extend_from_slice(&s);
    }

    let mut string_table = Vec::new();
    string_table.extend_from_slice(&0u16.to_le_bytes()); // wLength（回填）
    string_table.extend_from_slice(&0u16.to_le_bytes()); // wValueLength = 0
    string_table.extend_from_slice(&1u16.to_le_bytes()); // wType
    push_utf16z(&mut string_table, "040904B0"); // 语言/代码页：en-US, Unicode
    pad4(&mut string_table);
    string_table.extend_from_slice(&table);
    set_node_len(&mut string_table);

    let mut string_info = Vec::new();
    string_info.extend_from_slice(&0u16.to_le_bytes());
    string_info.extend_from_slice(&0u16.to_le_bytes());
    string_info.extend_from_slice(&1u16.to_le_bytes());
    push_utf16z(&mut string_info, "StringFileInfo");
    pad4(&mut string_info);
    string_info.extend_from_slice(&string_table);
    set_node_len(&mut string_info);

    // ── VS_VERSIONINFO 根节点 ──
    let mut root = Vec::new();
    root.extend_from_slice(&0u16.to_le_bytes()); // wLength
    root.extend_from_slice(&(fixed.len() as u16).to_le_bytes()); // wValueLength = 52
    root.extend_from_slice(&0u16.to_le_bytes()); // wType = 0（二进制）
    push_utf16z(&mut root, "VS_VERSION_INFO");
    pad4(&mut root);
    root.extend_from_slice(&fixed);
    pad4(&mut root);
    root.extend_from_slice(&string_info);
    set_node_len(&mut root);

    root
}

/// 写一个以 0 结尾的 UTF-16 字符串。
fn push_utf16z(buf: &mut Vec<u8>, s: &str) {
    for u in s.encode_utf16() {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
}

/// 补齐到 4 字节边界。
fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

/// 把节点开头的 wLength 回填成当前长度。
fn set_node_len(buf: &mut [u8]) {
    let len = buf.len() as u16;
    buf[0..2].copy_from_slice(&len.to_le_bytes());
}
