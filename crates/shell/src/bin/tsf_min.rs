//! **最小 TSF 宿主探针**（诊断用，不是产品代码）。
//!
//! # 它要回答的问题
//!
//! 「豆包输入法在本编辑器里打不进字」已经排除了很多东西：存储的每个方法都答了、
//! 光标位置答了、compartment 给了初值、`AssociateFocus` 绑了、profile 也确认激活了。
//! 剩下的问题是：**是不是我们这套宿主写错了**？
//!
//! 这个探针是一个**照 MSDN 示例写的最小宿主**：一个窗口、一段缓冲区、一个
//! `ITextStoreACP`，没有别的东西。它和编辑器共用同一套 `windows` 绑定，但**不共用**
//! 任何编辑器代码（存储是独立实现的一百来行）。
//!
//! 于是三种结果各自说明一件确定的事：
//!
//! | 探针里豆包能打字 | 说明 |
//! |---|---|
//! | **能** | 最小宿主够了 → 编辑器里多出来的东西（绘制 / AppState / 窗口样式）把它挡住了，去那边找 |
//! | **不能** | 连最标准的宿主都不行 → 问题在输入法或本会话环境，不在宿主写法 |
//! | 编辑器能、探针不能 | 说明我对「编辑器已经好了」的判断有误，回去重测 |
//!
//! # 用法
//!
//! ```text
//! tsf-min.exe --out C:\temp\probe.txt [--seconds 20]
//! ```
//!
//! 窗口开出来后（标题 `TsfMinProbe`）切到目标输入法，敲 `nihao` + 空格。程序在
//! 退出（关窗 / `Esc` / 到时）时把**缓冲区内容**写进 `--out`，同时把每一步存储调用
//! 打到 stderr（`PDC_IME_LOG` 也行）。
//!
//! # 为什么不开控制台窗口
//!
//! 它是 `[[bin]]` 但**不进发行包**：`cargo run --bin tsf-min -- --out …` 或在
//! `target\release\tsf-min.exe` 直接跑。GUI 子系统无所谓 —— 它本来只输出到 stderr。

#[cfg(not(windows))]
fn main() {
    eprintln!("tsf-min: 只有 Windows 才有 TSF");
}

#[cfg(windows)]
fn main() {
    imp::run();
}

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;
    use windows::core::{implement, Interface, Ref, Result as WinResult, BOOL, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        HWND, LPARAM, LRESULT, POINT, RECT, S_OK, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{ClientToScreen, HBRUSH, COLOR_WINDOW};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, PostMessageW};
    use windows::Win32::System::Com::{CoInitializeEx, CoCreateInstance, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Input::Ime::{IMECHARPOSITION, IMR_QUERYCHARPOSITION};
    use windows::Win32::UI::TextServices::{
        ITextStoreACP, ITextStoreACP_Impl, ITextStoreACPSink, ITfContext,
        ITfContextOwnerCompositionSink, ITfContextOwnerCompositionSink_Impl, ITfDocumentMgr,
        ITfKeystrokeMgr, ITfRange, ITfThreadMgr, TS_RUNINFO, TS_RT_PLAIN, TS_SELECTION_ACP,
        TS_STATUS, TS_TEXTCHANGE, TEXT_STORE_LOCK_FLAGS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
        CW_USEDEFAULT, MSG, SW_SHOW, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_IME_REQUEST, WM_KEYDOWN,
        WM_KEYUP, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };

    /// 探针的缓冲区（一段文字 + 光标）。故意做得极简：够输入法读写就行。
    struct State {
        buf: Vec<u16>,
        sel: (i32, i32),
        committed: Option<String>,
        hwnd: isize,
    }

    /// 存储被调用的次数与被**写**的次数：用来区分「输入法没来」和「来了但只读」。
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    static STATE: Mutex<State> = Mutex::new(State {
        buf: Vec::new(),
        sel: (0, 0),
        committed: None,
        hwnd: 0,
    });

    fn log(msg: &str) {
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        eprintln!("tsf-min: {msg}");
    }

    fn clamp(start: i32, end: i32, len: usize) -> (usize, usize) {
        let len = len as i32;
        let s = start.clamp(0, len) as usize;
        let e = end.clamp(0, len) as usize;
        if s <= e { (s, e) } else { (e, s) }
    }

    #[implement(ITextStoreACP, ITfContextOwnerCompositionSink)]
    struct MiniStore {
        #[allow(dead_code)] // 只为让对象在堆上有实体（同 tsf.rs 的理由）。
        tag: u32,
    }

    thread_local! {
        static SINK: std::cell::RefCell<Option<ITextStoreACPSink>> = const { std::cell::RefCell::new(None) };
    }

    impl ITextStoreACP_Impl for MiniStore_Impl {
        fn AdviseSink(&self, _riid: *const GUID, punk: Ref<windows::core::IUnknown>, _mask: u32) -> WinResult<()> {
            let sink: Option<ITextStoreACPSink> = punk.as_ref().and_then(|u| u.cast().ok());
            SINK.with(|s| *s.borrow_mut() = sink);
            log("AdviseSink");
            Ok(())
        }

        fn UnadviseSink(&self, _punk: Ref<windows::core::IUnknown>) -> WinResult<()> {
            SINK.with(|s| *s.borrow_mut() = None);
            Ok(())
        }

        fn RequestLock(&self, flags: u32) -> WinResult<HRESULT> {
            log(&format!("RequestLock 0x{flags:x}"));
            let sink = SINK.with(|s| s.borrow().clone());
            if let Some(sink) = sink {
                // SAFETY: 只转发标志位。
                unsafe { sink.OnLockGranted(TEXT_STORE_LOCK_FLAGS(flags)) }?;
            }
            Ok(S_OK)
        }

        fn GetStatus(&self) -> WinResult<TS_STATUS> {
            log("GetStatus");
            Ok(TS_STATUS { dwDynamicFlags: 0, dwStaticFlags: 0 })
        }

        fn QueryInsert(&self, a: i32, b: i32, _cch: u32, ps: *mut i32, pe: *mut i32) -> WinResult<()> {
            log("QueryInsert");
            let len = STATE.lock().map(|s| s.buf.len()).unwrap_or(0);
            let (s, e) = clamp(a, b, len);
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !ps.is_null() { *ps = s as i32; }
                if !pe.is_null() { *pe = e as i32; }
            }
            Ok(())
        }

        fn GetSelection(&self, index: u32, _n: u32, sel: *mut TS_SELECTION_ACP, fetched: *mut u32) -> WinResult<()> {
            log(&format!("GetSelection idx={index}"));
            if index != 0 && index != windows::Win32::UI::TextServices::TS_DEFAULT_SELECTION {
                // SAFETY: 出参由 TSF 提供。
                unsafe { if !fetched.is_null() { *fetched = 0; } }
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::UI::TextServices::TS_E_NOSELECTION,
                ));
            }
            let s = STATE.lock().map(|s| s.sel).unwrap_or((0, 0));
            // SAFETY: 出参由 TSF 提供（ulcount ≥ 1）。
            unsafe {
                if !sel.is_null() {
                    *sel = TS_SELECTION_ACP { acpStart: s.0, acpEnd: s.1, style: Default::default() };
                }
                if !fetched.is_null() { *fetched = 1; }
            }
            Ok(())
        }

        fn SetSelection(&self, count: u32, sel: *const TS_SELECTION_ACP) -> WinResult<()> {
            log("SetSelection");
            if count == 0 || sel.is_null() {
                return Ok(());
            }
            // SAFETY: TSF 保证 sel 指向 count 个结构体。
            let s0 = unsafe { *sel };
            if let Ok(mut s) = STATE.lock() {
                let len = s.buf.len();
                let (a, b) = clamp(s0.acpStart, s0.acpEnd, len);
                s.sel = (a as i32, b as i32);
            }
            Ok(())
        }

        fn GetText(
            &self,
            start: i32,
            end: i32,
            buf: PWSTR,
            req: u32,
            ret: *mut u32,
            runs: *mut TS_RUNINFO,
            runs_req: u32,
            runs_ret: *mut u32,
            next: *mut i32,
        ) -> WinResult<()> {
            log(&format!("GetText [{start},{end}) req={req}"));
            let copy = {
                let s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(
                    windows::Win32::UI::TextServices::TS_E_NOLOCK,
                ))?;
                let (a, b) = clamp(start, end, s.buf.len());
                s.buf[a..b].to_vec()
            };
            let n = copy.len().min(req as usize);
            // SAFETY: TSF 保证 buf 至少有 req 个码元的空间。
            unsafe {
                if !buf.is_null() && n > 0 {
                    std::ptr::copy_nonoverlapping(copy.as_ptr(), buf.0, n);
                }
                if !ret.is_null() { *ret = n as u32; }
                if !runs_ret.is_null() {
                    if !runs.is_null() && runs_req > 0 {
                        *runs = TS_RUNINFO { uCount: n as u32, r#type: TS_RT_PLAIN };
                        *runs_ret = 1;
                    } else {
                        *runs_ret = 0;
                    }
                }
                if !next.is_null() { *next = start.saturating_add(n as i32); }
            }
            Ok(())
        }

        fn SetText(&self, _flags: u32, start: i32, end: i32, text: &PCWSTR, cch: u32) -> WinResult<TS_TEXTCHANGE> {
            // SAFETY: TSF 保证 text 指向 cch 个码元。
            WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let units: Vec<u16> = unsafe { std::slice::from_raw_parts(text.0, cch as usize) }.to_vec();
            log(&format!("SetText [{start},{end}) cch={cch} {:?}", String::from_utf16_lossy(&units)));
            let (a, old_end, new_end) = {
                let mut s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(
                    windows::Win32::UI::TextServices::TS_E_NOLOCK,
                ))?;
                let (a, b) = clamp(start, end, s.buf.len());
                s.buf.splice(a..b, units.iter().copied());
                let new_end = a + units.len();
                s.sel = (new_end as i32, new_end as i32);
                (a, b, new_end)
            };
            Ok(TS_TEXTCHANGE { acpStart: a as i32, acpOldEnd: old_end as i32, acpNewEnd: new_end as i32 })
        }

        fn GetFormattedText(&self, _a: i32, _b: i32) -> WinResult<windows::Win32::System::Com::IDataObject> {
            Err(windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_FORMAT))
        }

        fn GetEmbedded(&self, _p: i32, _s: *const GUID, _iid: *const GUID) -> WinResult<windows::core::IUnknown> {
            Err(windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOOBJECT))
        }

        fn QueryInsertEmbedded(&self, _s: *const GUID, _f: *const windows::Win32::System::Com::FORMATETC) -> WinResult<BOOL> {
            Ok(BOOL(0))
        }

        fn InsertEmbedded(&self, _fl: u32, _a: i32, _b: i32, _d: Ref<windows::Win32::System::Com::IDataObject>) -> WinResult<TS_TEXTCHANGE> {
            Err(windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_FORMAT))
        }

        fn InsertTextAtSelection(
            &self,
            flags: u32,
            text: &PCWSTR,
            cch: u32,
            pstart: *mut i32,
            pend: *mut i32,
            change: *mut TS_TEXTCHANGE,
        ) -> WinResult<()> {
            // SAFETY: TSF 保证 text 指向 cch 个码元。
            WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let units: Vec<u16> = unsafe { std::slice::from_raw_parts(text.0, cch as usize) }.to_vec();
            log(&format!("InsertTextAtSelection flags=0x{flags:x} {:?}", String::from_utf16_lossy(&units)));
            let sel = STATE.lock().map(|s| s.sel).unwrap_or((0, 0));
            if flags & windows::Win32::UI::TextServices::TF_IAS_QUERYONLY.0 != 0 {
                // SAFETY: 出参由 TSF 提供。
                unsafe {
                    if !pstart.is_null() { *pstart = sel.0; }
                    if !pend.is_null() { *pend = sel.0 + units.len() as i32; }
                }
                return Ok(());
            }
            let (a, old_end, new_end) = {
                let mut s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(
                    windows::Win32::UI::TextServices::TS_E_NOLOCK,
                ))?;
                let (a, b) = clamp(sel.0, sel.1, s.buf.len());
                s.buf.splice(a..b, units.iter().copied());
                let new_end = a + units.len();
                s.sel = (new_end as i32, new_end as i32);
                (a, b, new_end)
            };
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !pstart.is_null() { *pstart = a as i32; }
                if !pend.is_null() { *pend = new_end as i32; }
                if !change.is_null() {
                    *change = TS_TEXTCHANGE { acpStart: a as i32, acpOldEnd: old_end as i32, acpNewEnd: new_end as i32 };
                }
            }
            Ok(())
        }

        fn InsertEmbeddedAtSelection(&self, _f: u32, _d: Ref<windows::Win32::System::Com::IDataObject>, _a: *mut i32, _b: *mut i32, _c: *mut TS_TEXTCHANGE) -> WinResult<()> {
            Err(windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_FORMAT))
        }

        fn RequestSupportedAttrs(&self, _fl: u32, _n: u32, _a: *const GUID) -> WinResult<()> {
            log("RequestSupportedAttrs");
            Ok(())
        }

        fn RequestAttrsAtPosition(&self, _p: i32, _n: u32, _a: *const GUID, _fl: u32) -> WinResult<()> {
            Ok(())
        }

        fn RequestAttrsTransitioningAtPosition(&self, _p: i32, _n: u32, _a: *const GUID, _fl: u32) -> WinResult<()> {
            Ok(())
        }

        fn FindNextAttrTransition(&self, _a: i32, _b: i32, _n: u32, _x: *const GUID, _fl: u32, next: *mut i32, found: *mut BOOL, _off: *mut i32) -> WinResult<()> {
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !next.is_null() { *next = 0; }
                if !found.is_null() { *found = BOOL(0); }
            }
            Ok(())
        }

        fn RetrieveRequestedAttrs(&self, _n: u32, _v: *mut windows::Win32::UI::TextServices::TS_ATTRVAL, fetched: *mut u32) -> WinResult<()> {
            // SAFETY: 出参由 TSF 提供。
            unsafe { if !fetched.is_null() { *fetched = 0; } }
            Ok(())
        }

        fn GetEndACP(&self) -> WinResult<i32> {
            Ok(STATE.lock().map(|s| s.buf.len() as i32).unwrap_or(0))
        }

        fn GetActiveView(&self) -> WinResult<u32> {
            Ok(0)
        }

        fn GetACPFromPoint(&self, _v: u32, _pt: *const POINT, _fl: u32) -> WinResult<i32> {
            Err(windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOLAYOUT))
        }

        fn GetTextExt(&self, _v: u32, _a: i32, _b: i32, prc: *mut RECT, clipped: *mut BOOL) -> WinResult<()> {
            log("GetTextExt");
            let hwnd = HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void);
            let mut pt = POINT { x: 40, y: 40 };
            // SAFETY: hwnd 是本线程的窗口；pt 是栈上变量。
            unsafe { let _ = ClientToScreen(hwnd, &mut pt); }
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !prc.is_null() {
                    *prc = RECT { left: pt.x, top: pt.y, right: pt.x + 2, bottom: pt.y + 24 };
                }
                if !clipped.is_null() { *clipped = BOOL(0); }
            }
            Ok(())
        }

        fn GetScreenExt(&self, _v: u32) -> WinResult<RECT> {
            let hwnd = HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void);
            let mut client = RECT::default();
            let mut origin = POINT { x: 0, y: 0 };
            // SAFETY: 出参都是栈上变量。
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
                let _ = ClientToScreen(hwnd, &mut origin);
            }
            Ok(RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + client.right,
                bottom: origin.y + client.bottom,
            })
        }

        fn GetWnd(&self, _v: u32) -> WinResult<HWND> {
            Ok(HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void))
        }
    }

    impl ITfContextOwnerCompositionSink_Impl for MiniStore_Impl {
        fn OnStartComposition(&self, _v: Ref<windows::Win32::UI::TextServices::ITfCompositionView>) -> WinResult<BOOL> {
            log("OnStartComposition");
            Ok(BOOL(1))
        }

        fn OnUpdateComposition(
            &self,
            _v: Ref<windows::Win32::UI::TextServices::ITfCompositionView>,
            _r: Ref<ITfRange>,
        ) -> WinResult<()> {
            log("OnUpdateComposition");
            Ok(())
        }

        fn OnEndComposition(&self, _v: Ref<windows::Win32::UI::TextServices::ITfCompositionView>) -> WinResult<()> {
            let text = {
                let mut s = match STATE.lock() {
                    Ok(s) => s,
                    Err(_) => return Ok(()),
                };
                let t = String::from_utf16_lossy(&s.buf);
                s.buf.clear();
                s.sel = (0, 0);
                t
            };
            log(&format!("OnEndComposition -> {text:?}"));
            if let Ok(mut s) = STATE.lock() {
                s.committed = Some(text);
            }
            Ok(())
        }
    }

    struct Session {
        /// 三个对象只为了**活着**（TSF 的上下文被释放后存储就收不到回调了）。
        #[allow(dead_code)]
        mgr: ITfThreadMgr,
        #[allow(dead_code)]
        doc: ITfDocumentMgr,
        #[allow(dead_code)]
        ctx: ITfContext,
        keys: ITfKeystrokeMgr,
        #[allow(dead_code)]
        store: ITextStoreACP,
    }

    thread_local! {
        /// 会话只在本线程用（TSF 是单线程套间）。
        static SESSION: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) };
    }

    fn tsf_init(hwnd: isize) {
        if let Ok(mut s) = STATE.lock() {
            s.hwnd = hwnd;
        }
        // SAFETY: 标准 COM + TSF 初始化；失败就打出原因并继续（探针照常显示窗口）。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let profiles: windows::Win32::UI::TextServices::ITfInputProcessorProfiles =
                match CoCreateInstance(
                    &windows::Win32::UI::TextServices::CLSID_TF_InputProcessorProfiles,
                    None,
                    CLSCTX_INPROC_SERVER,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        log(&format!("profile 对象拿不到：{e}"));
                        return;
                    }
                };
            let _ = profiles;
            let mgr: ITfThreadMgr = match CoCreateInstance(
                &windows::Win32::UI::TextServices::CLSID_TF_ThreadMgr,
                None,
                CLSCTX_INPROC_SERVER,
            ) {
                Ok(m) => m,
                Err(e) => {
                    log(&format!("thread mgr 拿不到：{e}"));
                    return;
                }
            };
            let tid = match mgr.Activate() {
                Ok(t) => t,
                Err(e) => {
                    log(&format!("Activate 失败：{e}"));
                    return;
                }
            };
            let doc = match mgr.CreateDocumentMgr() {
                Ok(d) => d,
                Err(e) => {
                    log(&format!("CreateDocumentMgr 失败：{e}"));
                    return;
                }
            };
            let store: ITextStoreACP = MiniStore { tag: 1 }.into();
            let unk: windows::core::IUnknown = match store.cast() {
                Ok(u) => u,
                Err(e) => {
                    log(&format!("cast IUnknown 失败：{e}"));
                    return;
                }
            };
            let mut ctx: Option<ITfContext> = None;
            let mut cookie = 0u32;
            if let Err(e) = doc.CreateContext(tid, 0, &unk, &mut ctx, &mut cookie) {
                log(&format!("CreateContext 失败：{e}"));
                return;
            }
            let Some(ctx) = ctx else {
                log("CreateContext 返回空上下文");
                return;
            };
            let _ = mgr.AssociateFocus(HWND(hwnd as *mut core::ffi::c_void), &doc);
            let _ = doc.Push(Some(&ctx));
            let _ = mgr.SetFocus(Some(&doc));
            let keys = match mgr.cast::<ITfKeystrokeMgr>() {
                Ok(k) => k,
                Err(e) => {
                    log(&format!("KeystrokeMgr 拿不到：{e}"));
                    return;
                }
            };
            log("TSF 会话就绪");
            SESSION.with(|s| *s.borrow_mut() = Some(Session { mgr, doc, ctx, keys, store }));
        }
    }

    /// `WM_IME_REQUEST`：回答「光标在屏幕上的哪儿」。
    fn answer_ime_request(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if wparam.0 as u32 != IMR_QUERYCHARPOSITION || lparam.0 == 0 {
            // SAFETY: 交回默认窗口过程。
            return unsafe { DefWindowProcW(hwnd, WM_IME_REQUEST, wparam, lparam) };
        }
        let mut pt = POINT { x: 40, y: 40 };
        let mut client = RECT::default();
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: 出参都是栈上变量。
        unsafe {
            let _ = ClientToScreen(hwnd, &mut pt);
            let _ = GetClientRect(hwnd, &mut client);
            let _ = ClientToScreen(hwnd, &mut origin);
            let info = IMECHARPOSITION {
                dwSize: core::mem::size_of::<IMECHARPOSITION>() as u32,
                dwCharPos: 0,
                pt,
                cLineHeight: 24,
                rcDocument: RECT {
                    left: origin.x,
                    top: origin.y,
                    right: origin.x + client.right,
                    bottom: origin.y + client.bottom,
                },
            };
            std::ptr::write(lparam.0 as *mut IMECHARPOSITION, info);
        }
        log("IMR_QUERYCHARPOSITION 已回答");
        LRESULT(1)
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_IME_REQUEST => answer_ime_request(hwnd, wparam, lparam),
            WM_CHAR => {
                let unit = (wparam.0 & 0xFFFF) as u16;
                if let Ok(mut s) = STATE.lock() {
                    let at = s.sel.0.max(0) as usize;
                    let at = at.min(s.buf.len());
                    s.buf.insert(at, unit);
                    s.sel = (at as i32 + 1, at as i32 + 1);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                // 什么都不画：探针只关心输入法，画面交给系统刷白。
                // SAFETY: BeginPaint/EndPaint 成对。
                unsafe {
                    let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                    let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                    let _ = windows::Win32::Graphics::Gdi::FillRect(
                        hdc,
                        &ps.rcPaint,
                        HBRUSH(COLOR_WINDOW.0 as isize as *mut core::ffi::c_void),
                    );
                    let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                // SAFETY: 销毁自己的窗口。
                unsafe { let _ = DestroyWindow(hwnd); }
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: 结束消息循环。
                unsafe { PostQuitMessage(0); }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn arg_value(name: &str) -> Option<String> {
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            if a == name {
                return args.next();
            }
        }
        None
    }

    pub fn run() {
        let out = arg_value("--out").unwrap_or_else(|| "tsf-min-out.txt".to_string());
        let seconds: u64 = arg_value("--seconds")
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);
        // SAFETY: 注册窗口类 + 建窗口，都是标准 Win32 用法。
        let hwnd = unsafe {
            let class = windows::core::w!("TsfMinProbe");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hbrBackground: HBRUSH(COLOR_WINDOW.0 as isize as *mut core::ffi::c_void),
                lpszClassName: class,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            let hwnd = match CreateWindowExW(
                Default::default(),
                class,
                windows::core::w!("TsfMinProbe —— 最小 TSF 宿主探针（切到输入法敲 nihao + 空格）"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                900,
                400,
                None,
                None,
                None,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    log(&format!("CreateWindowExW 失败：{e}"));
                    return;
                }
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            hwnd
        };
        log(&format!("窗口 hwnd={:?}", hwnd.0));
        tsf_init(hwnd.0 as isize);

        // 消息循环：`TranslateMessage` **之前**问输入法要不要这个键。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        let mut msg = MSG::default();
        loop {
            if std::time::Instant::now() > deadline {
                log("到时退出");
                // SAFETY: 让循环自己收到 WM_QUIT。
                unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }
                    .ok();
            }
            // SAFETY: msg 由本函数拥有。
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if ret.0 == 0 || ret.0 == -1 {
                break;
            }
            let down = matches!(msg.message, WM_KEYDOWN | 0x0104);
            let up = matches!(msg.message, WM_KEYUP | 0x0105);
            let mut eaten = false;
            if down || up {
                SESSION.with(|slot| {
                    if let Some(s) = slot.borrow().as_ref() {
                    // SAFETY: 只查询 + 转发。
                    unsafe {
                        let t = if down {
                            s.keys.TestKeyDown(msg.wParam, msg.lParam)
                        } else {
                            s.keys.TestKeyUp(msg.wParam, msg.lParam)
                        };
                        eaten = matches!(t, Ok(v) if v.as_bool());
                        if eaten {
                            let _ = if down {
                                s.keys.KeyDown(msg.wParam, msg.lParam)
                            } else {
                                s.keys.KeyUp(msg.wParam, msg.lParam)
                            };
                        }
                    }
                    }
                });
            }
            if !eaten {
                // SAFETY: msg 已由 GetMessageW 填充。
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        // 收尾：把缓冲区写进 `--out`（有合成结果就写结果，否则写缓冲区）。
        let (buf, committed) = {
            let s = STATE.lock().unwrap();
            (String::from_utf16_lossy(&s.buf), s.committed.clone())
        };
        let text = committed.clone().unwrap_or(buf);
        let _ = std::fs::write(&out, text.as_bytes());
        let calls = CALLS.load(std::sync::atomic::Ordering::Relaxed);
        let writes = WRITES.load(std::sync::atomic::Ordering::Relaxed);
        log(&format!("写出 {out}（committed={committed:?}）"));
        // 结论一行写清楚：「空」不代表探针坏了，而是输入法什么都没写。
        if text.is_empty() {
            eprintln!("tsf-min: 结论：输入法没有送出任何文字（存储被调 {calls} 次、写操作 {writes} 次）");
        } else {
            eprintln!("tsf-min: 结论：输入法送出了 [{text}]（存储被调 {calls} 次、写操作 {writes} 次）");
        }
    }
}
