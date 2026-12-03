use super::*;

/// **P4**：点开头的名字默认不进树；打开 `sidebar.show_hidden` 才进来。
#[test]
fn the_sidebar_hides_dot_names_unless_asked() {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            set_show_hidden(self.0);
        }
    }
    let _g = Guard(show_hidden());
    // **切片 F2 顺带修**：这条测试经 `RealFs` 读目录，必须与「启动零读目录」那条
    // 断言共用一把锁（与 `filetree` 里其它碰 `RealFs` 的测试同一条纪律）。
    let _fs = real_fs_lock();
    let dir = projectdocs_testutil::TempDir::new("shell/filetree", "hidden-names");
    dir.write(".env", b"x");
    dir.write("visible.txt", b"y");

    set_show_hidden(false);
    let mut t = Tree::new(dir.path().to_path_buf());
    t.open(&RealFs);
    assert_eq!(t.rows(usize::MAX).len(), 2, "根 + visible.txt；.env 被隐藏");

    set_show_hidden(true);
    let mut t = Tree::new(dir.path().to_path_buf());
    t.open(&RealFs);
    assert_eq!(t.rows(usize::MAX).len(), 3, "打开后 .env 也出现");
}
