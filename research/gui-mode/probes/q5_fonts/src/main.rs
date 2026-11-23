// q5_fonts — 字形回退与首次排版耗时：纯 Rust 栈（fontique + skrifa）vs DirectWrite。
//
// 回答第二阶段遗留项 Q5：**自建文本层在 Windows 上，找字体 + 解析 + 逐字符回退要多久？
// CJK 覆盖可靠吗？**
//
// 四段，各自计时（都从 main 起算）：
//   collection   Collection::new + 系统字体枚举（「找到微软雅黑在哪」）
//   query        对一段混合文本逐字符查询「哪族字体能画这个字」（回退的核心）
//   parse        skrifa 解析主字体，数它覆盖多少个码位
//   directwrite  建 DWrite 工厂 + TextFormat + TextLayout（交给系统做回退与整形）
//
// 注意 fontique 的借用关系：`collection.query(&mut cache)` 会同时可变借用两者，
// 且在 query 存活期间不能再碰 collection。所以每段各自开作用域，把结果先收集出来。
//
// 用法：
//   q5_fonts          # 纯 Rust
//   q5_fonts --dw     # 加 DirectWrite 对照
//   q5_fonts --show   # stderr 打印每个字符落到哪个字体

use std::time::Instant;

use fontique::{
    Attributes, Collection, CollectionOptions, FontStyle, FontWeight, FontWidth, SourceCache,
    SourceCacheOptions,
};
use skrifa::FontRef;

/// 混合文本：ASCII + 汉字 + 假名 + 生僻字 + 符号。
/// 龘靐齉 这几个字很多字体不覆盖，用来暴露回退失败（豆腐块）。
const SAMPLE: &str = "fn main() { let x = 42; } // 中文注释 日本語のテキスト 龘靐齉爩 ❌ ✓ …";

const MONO: &str = "Cascadia Mono";
const CJK: &str = "Microsoft YaHei";

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let do_dw = argv.iter().any(|a| a == "--dw");
    let show = argv.iter().any(|a| a == "--show");
    let no_restrict = argv.iter().any(|a| a == "--no-restrict");
    let list = argv.iter().any(|a| a == "--list");

    let t_all = Instant::now();

    // ---------- 1) 建集合（枚举系统字体）----------
    let t = Instant::now();
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    let mut cache = SourceCache::new(SourceCacheOptions::default());
    let collection_ms = t.elapsed().as_secs_f64() * 1000.0;

    if list {
        for (id, name) in {
            let ids: Vec<_> = collection.family_ids().collect();
            ids.into_iter().filter_map(|i| collection.family_name(i).map(|n| (i, n.to_string()))).collect::<Vec<_>>()
        } {
            let has = collection.family(id).map(|f| f.fonts().len()).unwrap_or(0);
            eprintln!("{} fonts={}", name, has);
        }
        return;
    }

    // ---------- 2) 逐字符回退查询 ----------
    let t = Instant::now();
    let mut per_char: Vec<(char, String)> = Vec::new();
    let mut missing = 0usize;
    let mut fallback_used = 0usize;
    let family_count;
    {
        // 先把 id -> 名字映射抓好（query 之后 collection 就不能再借了）
        let mut id_to_name = std::collections::HashMap::new();
        let ids: Vec<_> = collection.family_ids().collect();
        for id in &ids {
            if let Some(n) = collection.family_name(*id) {
                id_to_name.insert(*id, n.to_string());
            }
        }
        family_count = ids.len();

        let primary = collection.family_id(MONO).or_else(|| collection.family_id(CJK));

        // fontique 在 Windows 上用 DirectWrite 的 IDWriteFontFallback 按 script 提供回退表。
        // 关键：Query::set_fallbacks 收的是 **FallbackKey**（不是族列表），它内部再查表。
        // 不设它，查询链里只有首选族，CJK 必然落空 —— 这是本探针第一版踩的坑。
        use fontique::Script;
        // 极简 char -> ISO 15924 script 映射（只覆盖样本里出现的几类）
        fn script_of(ch: char) -> Script {
            let c = ch as u32;
            if (0x3040..=0x30FF).contains(&c) {
                // 假名落在 CJK 区间内，必须先判，否则永远走 Han
                Script::from_bytes(*b"Hira")
            } else if (0x3000..=0x9FFF).contains(&c) || (0xF900..=0xFAFF).contains(&c) {
                Script::from_bytes(*b"Hani")
            } else if (0x0400..=0x04FF).contains(&c) {
                Script::from_bytes(*b"Cyrl")
            } else if (0x0600..=0x06FF).contains(&c) {
                Script::from_bytes(*b"Arab")
            } else {
                Script::from_bytes(*b"Latn")
            }
        }
        let mut query = collection.query(&mut cache);
        if !no_restrict {
            if let Some(id) = primary {
                query.set_families([id]);
            }
        }
        query.set_attributes(Attributes::new(
            FontWidth::NORMAL,
            FontStyle::Normal,
            FontWeight::NORMAL,
        ));

        let mut last_script: Option<Script> = None;
        for ch in SAMPLE.chars() {
            if ch.is_whitespace() {
                continue;
            }
            let sc = script_of(ch);
            if last_script != Some(sc) {
                query.set_fallbacks(sc);   // 收 FallbackKey，内部查 DirectWrite 回退表
                last_script = Some(sc);
            }
            let mut hit: Option<String> = None;
            query.matches_with(|f| {
                if let Some(cmap) = f.charmap() {
                    if cmap.map(ch as u32).is_some() {
                        hit = Some(
                            id_to_name
                                .get(&f.family.0)
                                .cloned()
                                .unwrap_or_else(|| "<unknown>".into()),
                        );
                        return fontique::QueryStatus::Stop;
                    }
                }
                fontique::QueryStatus::Continue
            });
            match hit {
                Some(name) => {
                    if name != MONO {
                        fallback_used += 1;
                    }
                    per_char.push((ch, name));
                }
                None => {
                    missing += 1;
                    per_char.push((ch, "<missing>".into()));
                }
            }
        }
    }
    let query_ms = t.elapsed().as_secs_f64() * 1000.0;

    // ---------- 3) skrifa 解析主字体（query 已释放，可以再用 collection）----------
    let t = Instant::now();
    let mut parse_ok = false;
    let mut coverage = 0usize;
    if let Some(id) = collection.family_id(MONO) {
        // 先把 FontInfo 取出（Copy 的轻量结构），再单独借 cache
        let font_info = collection.family(id).and_then(|f| f.default_font().cloned());
        if let Some(fi) = font_info {
            if let Some(blob) = fi.load(Some(&mut cache)) {
                if let Ok(font) = FontRef::new(blob.as_ref()) {
                    let cmap = skrifa::MetadataProvider::charmap(&font);
                    coverage = (0u32..0x3000).filter(|&c| cmap.map(c).is_some()).count();
                    parse_ok = true;
                }
            }
        }
    }
    let parse_ms = t.elapsed().as_secs_f64() * 1000.0;

    // ---------- 4) DirectWrite 对照 ----------
    let mut dw_ms = f64::NAN;
    let mut dw_ok = false;
    if do_dw {
        #[cfg(windows)]
        {
            let t = Instant::now();
            dw_ok = unsafe { directwrite_probe(SAMPLE) };
            dw_ms = t.elapsed().as_secs_f64() * 1000.0;
        }
    }

    let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;

    println!(
        "{{\"probe\":\"q5_fonts\",\"directwrite\":{},\"families\":{},\
         \"collection_ms\":{:.2},\"query_ms\":{:.2},\"parse_ms\":{:.2},\
         \"directwrite_ms\":{:.2},\"total_ms\":{:.2},\
         \"chars\":{},\"missing\":{},\"fallback_used\":{},\
         \"parse_ok\":{},\"dw_ok\":{},\"coverage_bmp\":{}}}",
        do_dw, family_count,
        collection_ms, query_ms, parse_ms,
        dw_ms, total_ms,
        per_char.len(), missing, fallback_used,
        parse_ok, dw_ok, coverage
    );

    if show {
        for (ch, fam) in &per_char {
            eprintln!("U+{:04X} {:?} -> {}", *ch as u32, ch, fam);
        }
    }
}

/// DirectWrite 最小对照：建工厂 + TextFormat + TextLayout。
/// TextLayout 会触发系统级字形回退与整形，代表「交给系统做」的成本。
#[cfg(windows)]
unsafe fn directwrite_probe(text: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    };

    let factory: IDWriteFactory = match DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) {
        Ok(f) => f,
        Err(_) => return false,
    };

    let family: Vec<u16> = "Cascadia Mono\0".encode_utf16().collect();
    let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
    let fmt: IDWriteTextFormat = match factory.CreateTextFormat(
        PCWSTR(family.as_ptr()),
        None,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        14.0,
        PCWSTR(locale.as_ptr()),
    ) {
        Ok(f) => f,
        Err(_) => return false,
    };

    let wide: Vec<u16> = text.encode_utf16().collect();
    matches!(factory.CreateTextLayout(&wide, &fmt, 4096.0, 4096.0), Ok(_))
}






