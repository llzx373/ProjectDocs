// q3_winit_show — 定位「winit 让窗口可见看起来要 ~100 ms，而原生 ShowWindow 只要 9 ms」。
//
// 上一轮调查报告把这条列为「未归因」。本探针的结论会直接改写那条判断。
//
// 对照组（--case）：
//   plain     CreateWindow(不可见) -> set_visible(true) -> 立即退出
//   gap       CreateWindow(不可见) -> 空转 50 ms -> set_visible(true) -> 退出
//             用来区分「那 100 ms 在 set_visible 里」还是「在更早的 winit 初始化里」
//   visible   建窗时即 with_visible(true)，set_visible 不再调用
//   dark      with_theme(Dark) + 不可见建窗 + set_visible，检验主题探测是否是元凶
//
// 三个测量点：
//   t_create   create_window 返回
//   t_before   set_visible 调用前
//   t_after    set_visible 返回后
//
// 关键：winit 的 set_visible 把工作丢给 thread_executor 后**立即返回**。
// 所以 (t_after - t_before) 应当接近 0；真正的开销只能在 (t_before - t_create) 里被观察到，
// 而那段是 winit 内部的窗口状态/DPI/主题初始化，不是 ShowWindow。

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

mod clock {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(ft: *mut u64);
    }
    #[inline]
    pub fn qpc() -> i64 { let mut c = 0i64; unsafe { QueryPerformanceCounter(&mut c) }; c }
    pub fn freq() -> i64 { let mut f = 0i64; unsafe { QueryPerformanceFrequency(&mut f) }; f }
    #[inline]
    pub fn now() -> u64 { let mut f = 0u64; unsafe { GetSystemTimePreciseAsFileTime(&mut f) }; f }
    pub const EPOCH: u64 = 116_444_736_000_000_000;
    pub fn to_unix(t: u64) -> u64 { t.wrapping_sub(EPOCH) }
}

use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Theme, Window, WindowId};

struct Timings {
    t_entry: i64,
    t_create: i64,
    t_before_show: i64,
    t_after_show: i64,
    commit_unix: u64,
}

struct App {
    case: String,
    t: Timings,
    _theme: Arc<AtomicU64>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let base = Window::default_attributes()
            .with_title("q3_winit_show")
            .with_inner_size(winit::dpi::PhysicalSize::new(1280u32, 800u32));

        let attrs = match self.case.as_str() {
            "visible" => base.with_visible(true),
            "dark" => base.with_visible(false).with_theme(Some(Theme::Dark)),
            _ => base.with_visible(false),
        };

        let w = match el.create_window(attrs) {
            Ok(w) => w,
            Err(e) => { eprintln!("create_window: {e}"); el.exit(); return; }
        };
        self.t.t_create = clock::qpc();

        if self.case == "gap" {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(50);
            while std::time::Instant::now() < until { std::thread::yield_now(); }
        }

        if self.case == "second" {
            // 在同一进程里再建第二个窗口，测它的 set_visible。
            // 若明显更快 => 第一次的 ~100 ms 是一次性初始化。
            self.t.t_before_show = clock::qpc();
            w.set_visible(true);
            self.t.t_after_show = clock::qpc();

            let a2 = Window::default_attributes()
                .with_title("second").with_inner_size(winit::dpi::PhysicalSize::new(640u32, 480u32))
                .with_visible(false);
            if let Ok(w2) = el.create_window(a2) {
                let b = clock::qpc();
                w2.set_visible(true);
                let c = clock::qpc();
                println!("{{\"second_window_set_visible_ms\":{:.2}}}", (c - b) as f64 / clock::freq() as f64 * 1000.0);
                std::mem::forget(w2);
            }
        } else if self.case == "visible" {
            self.t.t_before_show = self.t.t_create;
            self.t.t_after_show = self.t.t_create;
        } else {
            self.t.t_before_show = clock::qpc();
            w.set_visible(true);           // 0.30：把任务投递给 thread_executor 后立即返回
            self.t.t_after_show = clock::qpc();
        }

        self.t.commit_unix = clock::to_unix(clock::now());
        let _ = &w;
        std::mem::forget(w); // 不销毁，进程直接退出（测的是启动，不是关闭）
        el.exit();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        if matches!(ev, WindowEvent::CloseRequested) { el.exit(); }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        el.set_control_flow(ControlFlow::Poll);
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let case = argv.iter().position(|a| a == "--case")
        .and_then(|i| argv.get(i + 1)).cloned().unwrap_or_else(|| "plain".into());

    let freq = clock::freq();
    let ms = |a: i64, b: i64| if a > 0 && b > 0 { (b - a) as f64 / freq as f64 * 1000.0 } else { 0.0 };

    let t_entry = clock::qpc();
    let el = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => { eprintln!("EventLoop::new: {e}"); return; }
    };

    let mut app = App {
        case: case.clone(),
        t: Timings { t_entry, t_create: 0, t_before_show: 0, t_after_show: 0, commit_unix: 0 },
        _theme: Arc::new(AtomicU64::new(0)),
    };
    if let Err(e) = el.run_app(&mut app) { eprintln!("run_app: {e}"); }

    let t = &app.t;
    println!(
        "{{\"probe\":\"q3_winit_show\",\"case\":\"{}\",\"commit_unix_100ns\":{},\
         \"window_create_ms\":{:.2},\"pre_show_gap_ms\":{:.2},\"set_visible_call_ms\":{:.2},\
         \"to_visible_ms\":{:.2}}}",
        case, t.commit_unix,
        ms(t.t_entry, t.t_create),
        ms(t.t_create, t.t_before_show),
        ms(t.t_before_show, t.t_after_show),
        ms(t.t_entry, t.t_after_show)
    );
}



