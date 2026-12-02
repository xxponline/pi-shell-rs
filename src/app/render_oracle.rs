//! 整帧取格观测口（`render-oracle`，design D7）。
//!
//! ratatui 的 `Backend::draw` 收到的是**增量** `(x, y, &Cell)` 序列（diff 流），
//! 直接把流剥转义拼成文本只能得到**绘制顺序**，滚动、覆盖、重绘都会让它偏离
//! 真实屏幕。本模块提供 [`FrameCapture`]——包住任意 [`Backend`]，在 `draw` 的
//! 格子序列上把整帧**重建**到 [`FrameOracle`] 句柄里；宿主持有同一句柄即可在
//! 任意时刻取「当前完整屏幕」（逐格字符与样式），并以最终格子为准断言。
//!
//! 不查询真实终端：尺寸与光标仍由内层后端（[`crate::app::virtual_terminal::
//! VirtualBackend`]）维护，本模块只做叠格与转发。

use std::sync::{Arc, Mutex};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Cell, CellWidth};
use ratatui::layout::{Position, Size};

/// 一帧完整屏幕：逐格字符与样式，按行优先（`y * width + x`）排列。
///
/// 由 [`FrameCapture`] 在每次 `draw` 的格子序列上重建；断言以这里的最终
/// 格子为准，而非绘制顺序文本。
#[derive(Clone, Debug)]
pub struct Frame {
    /// 列数（格宽）。
    width: u16,
    /// 行数（格高）。
    height: u16,
    /// 逐格快照，长度恒为 `width * height`。
    cells: Vec<Cell>,
}

/// 逐格相等：比对符号与前景/背景/修饰（`Cell` 自身未实现 `PartialEq`）。
///
/// 功能: 给「同状态两次取帧完全相同」提供值相等语义；
/// 输入: self/other — 两帧；
/// 输出: 尺寸、符号与配色/修饰全等时为 `true`
impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.cells.len() == other.cells.len()
            && self
                .cells
                .iter()
                .zip(other.cells.iter())
                .all(|(a, b)| {
                    a.symbol() == b.symbol()
                        && a.fg == b.fg
                        && a.bg == b.bg
                        && a.modifier == b.modifier
                })
    }
}

impl Eq for Frame {}

impl Frame {
    /// 列数。
    ///
    /// 功能: 取帧宽；输入: 无；输出: 格列数
    pub fn width(&self) -> u16 {
        self.width
    }

    /// 行数。
    ///
    /// 功能: 取帧高；输入: 无；输出: 格行数
    pub fn height(&self) -> u16 {
        self.height
    }

    /// 取单格快照。
    ///
    /// 功能: 读取坐标处的字符与样式；
    /// 输入: x — 列（0 起）；y — 行（0 起）；
    /// 输出: 越界返回 `None`，否则返回该格的 [`Cell`] 快照
    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.cells.get(usize::from(y) * usize::from(self.width) + usize::from(x))
    }

    /// 取一整行文本（逐格符号拼接，**不裁剪**尾部空格）。
    ///
    /// 功能: 把某行的格子按列序拼成字符串；宽字符（占 2 列）只取其首列符号、
    ///       跳过被它盖住的尾列——尾列在 ratatui 缓冲里是空格，直接拼会在
    ///       中日韩字符之间凭空插出空格；
    /// 输入: y — 行号（0 起）；
    /// 输出: 越界返回 `None`；否则为该行文本（含尾随空格，显示列数与帧宽一致）
    pub fn row(&self, y: u16) -> Option<String> {
        if y >= self.height {
            return None;
        }
        let start = usize::from(y) * usize::from(self.width);
        let end = start + usize::from(self.width);
        let mut out = String::new();
        let mut x = start;
        while x < end {
            let cell = &self.cells[x];
            let symbol = cell.symbol();
            let width = usize::from(symbol.cell_width().max(1));
            out.push_str(symbol);
            x += width; // 跳过宽字符盖住的尾列
        }
        Some(out)
    }

    /// 全部行文本（不裁剪尾部空格）。
    ///
    /// 功能: 逐行取 [`Frame::row`]；
    /// 输入: 无；
    /// 输出: 长度等于帧高的行文本切片
    pub fn rows(&self) -> Vec<String> {
        (0..self.height).map(|y| self.row(y).unwrap_or_default()).collect()
    }

    /// 整屏文本（每行 `trim_end` 后以 `\n` 连接）。
    ///
    /// 功能: 供 `contains` 类断言使用的可读整屏；
    /// 输入: 无；
    /// 输出: 单个字符串；行尾空格已裁剪，行序与屏幕一致
    pub fn text(&self) -> String {
        self.rows()
            .iter()
            .map(|r| r.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 整屏是否包含给定子串。
    ///
    /// 功能: 等价 `self.text().contains(needle)`；
    /// 输入: needle — 待查子串；
    /// 输出: 命中任一行即 `true`
    pub fn contains(&self, needle: &str) -> bool {
        self.text().contains(needle)
    }
}

/// 整帧观测句柄：`Clone` 共享同一份帧，读侧随时快照、写侧由装饰器叠格。
///
/// 宿主（embed 线程）与观测方（测试线程）各持一份，互不阻塞：写侧在
/// `draw` 内加锁叠格，读侧 `snapshot()` 取不可变副本。
#[derive(Clone)]
pub struct FrameOracle(Arc<Mutex<Frame>>);

impl FrameOracle {
    /// 建一个指定列/行数的空帧句柄（全空格）。
    ///
    /// 功能: 分配空白帧并返回共享句柄；
    /// 输入: cols — 列数；rows — 行数；
    /// 输出: 可克隆的 [`FrameOracle`]（后续尺寸由 `draw` 前的 `size()` 同步）
    pub fn new(cols: u16, rows: u16) -> Self {
        let area = usize::from(cols) * usize::from(rows);
        Self(Arc::new(Mutex::new(Frame {
            width: cols,
            height: rows,
            cells: vec![Cell::default(); area],
        })))
    }

    /// 取当前整帧快照（不可变副本）。
    ///
    /// 功能: 锁内克隆整帧后释放锁；
    /// 输入: 无；
    /// 输出: [`Frame`] 快照——同状态两次取帧必须完全相等
    pub fn snapshot(&self) -> Frame {
        self.0.lock().unwrap().clone()
    }

    /// 取当前整帧的全部行文本。
    ///
    /// 功能: 快照后取 [`Frame::rows`]；
    /// 输入: 无；
    /// 输出: 逐行文本（含尾随空格），供「按格子行比较」断言
    pub fn rows(&self) -> Vec<String> {
        self.snapshot().rows()
    }

    /// 取当前整屏文本（每行已 `trim_end`）。
    ///
    /// 功能: 快照后取 [`Frame::text`]；
    /// 输入: 无；
    /// 输出: 单个字符串
    pub fn text(&self) -> String {
        self.snapshot().text()
    }

    /// 整屏是否包含给定子串。
    ///
    /// 功能: 快照后做子串判定；
    /// 输入: needle — 待查子串；
    /// 输出: 命中即 `true`
    pub fn contains(&self, needle: &str) -> bool {
        self.snapshot().contains(needle)
    }

    /// 把整帧重置为指定尺寸的空白帧。
    ///
    /// 功能: 丢弃已有内容、按新尺寸分配全空格帧；
    /// 输入: width/height — 新列行数；
    /// 输出: 无返回值；副作用为句柄内容清空
    ///
    /// 用途：一个句柄只对应**一个**终端的当前状态。新终端的前帧是空白的
    /// （ratatui 首帧只发非空格子），句柄若残留上一终端内容，那些「新屏为空格
    /// 而旧屏非空」的格子永远不会被 diff 覆盖，会一直串屏——故构造装饰器时
    /// 必须先清空。
    pub fn reset_blank(&self, width: u16, height: u16) {
        let mut frame = self.0.lock().unwrap();
        frame.width = width;
        frame.height = height;
        frame.cells = vec![Cell::default(); usize::from(width) * usize::from(height)];
    }

    /// 按新尺寸重排帧（保留同坐标内容，越界裁掉、新增处补空格）。
    ///
    /// 功能: 尺寸变化时同步帧形状——与 ratatui 缓冲的裁剪/补位口径一致；
    /// 输入: width/height — 新列行数；
    /// 输出: 无返回值；副作用为帧尺寸与格子重排
    fn ensure_size(&self, width: u16, height: u16) {
        let mut frame = self.0.lock().unwrap();
        if frame.width == width && frame.height == height {
            return;
        }
        let mut cells = vec![Cell::default(); usize::from(width) * usize::from(height)];
        for y in 0..height.min(frame.height) {
            for x in 0..width.min(frame.width) {
                let old = usize::from(y) * usize::from(frame.width) + usize::from(x);
                let new = usize::from(y) * usize::from(width) + usize::from(x);
                cells[new] = frame.cells[old].clone();
            }
        }
        frame.width = width;
        frame.height = height;
        frame.cells = cells;
    }

    /// 叠一格（**末值生效**：同一格多次重绘取最后一次）。
    ///
    /// 功能: 把 `draw` 序列中的一格写进整帧；该格为宽字符（占 2 列）时一并
    ///       把被盖住的尾列清成空格——diff 明确跳过宽字符的尾列，尾列若留着
    ///       旧内容就会在宽字后面拖出残字；
    /// 输入: x/y — 坐标（越界忽略）；cell — 该格的字符与样式快照；
    /// 输出: 无返回值；副作用为帧内该格（及其宽字符尾列）被覆盖
    fn apply(&self, x: u16, y: u16, cell: &Cell) {
        let mut frame = self.0.lock().unwrap();
        if x >= frame.width || y >= frame.height {
            return;
        }
        let idx = usize::from(y) * usize::from(frame.width) + usize::from(x);
        let width = usize::from(cell.symbol().cell_width().max(1));
        if let Some(slot) = frame.cells.get_mut(idx) {
            *slot = cell.clone();
        }
        // 宽字符盖住的尾列一并清空（越界由 get_mut 自然忽略）。
        for offset in 1..width {
            if let Some(slot) = frame.cells.get_mut(idx + offset) {
                *slot = Cell::default();
            }
        }
    }
}

/// 整帧取格的 [`Backend`] 装饰器（观测口的承诺口径）。
///
/// 在 `draw` 收到的 `(x, y, &Cell)` 序列上重建整帧并**转发**给内层后端，
/// 其余 Backend 方法全部委托——尺寸与光标仍由内层维护，不查询真实终端。
///
/// `oracle` 为 `None` 时为纯透传（不建帧、不叠格），仅多一次分支判断。
pub struct FrameCapture<B: Backend> {
    inner: B,
    oracle: Option<FrameOracle>,
}

impl<B: Backend> FrameCapture<B> {
    /// 构造装饰器。
    ///
    /// 功能: 包住内层后端并决定是否叠格；注入句柄时**先把它重置为空白帧**
    ///       （尺寸取内层 `size()`）——新终端的前帧是空白的，句柄若残留上一个
    ///       终端的内容会串屏，详见 [`FrameOracle::reset_blank`]；
    /// 输入: inner — 被装饰的后端；oracle — 观测句柄，`None` = 纯透传；
    /// 输出: 装饰器（[`FrameCapture::oracle`] 可取回句柄）
    pub fn new(inner: B, oracle: Option<FrameOracle>) -> Self {
        let size = inner.size().ok();
        if let (Some(oracle), Some(size)) = (&oracle, size) {
            oracle.reset_blank(size.width, size.height);
        }
        Self { inner, oracle }
    }

    /// 取观测句柄（供宿主交给观测方）。
    ///
    /// 功能: 返回构造时注入的句柄；
    /// 输入: 无；
    /// 输出: `Some` = 已开启整帧观测，`None` = 透传形态
    pub fn oracle(&self) -> Option<FrameOracle> {
        self.oracle.clone()
    }

    /// 拆出内层后端。
    ///
    /// 功能: 消费装饰器取回内层；
    /// 输入: 无；
    /// 输出: 内层后端（帧句柄已随装饰器丢弃，已叠内容仍留在共享句柄里）
    pub fn into_inner(self) -> B {
        self.inner
    }
}

impl<B: Backend> Backend for FrameCapture<B> {
    type Error = B::Error;

    /// 把格子序列叠进整帧后原样转发。
    ///
    /// 功能: 先按内层 `size()` 同步帧尺寸，再逐格覆盖（末值生效），
    ///       最后把同一序列交给内层生成实际输出；
    /// 输入: content — `(x, y, &Cell)` 增量序列；
    /// 输出: 内层的绘制结果；副作用为整帧被推进到本次绘制后的屏幕
    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let cells: Vec<(u16, u16, &'a Cell)> = content.collect();
        if let Some(oracle) = &self.oracle {
            if let Ok(size) = self.inner.size() {
                oracle.ensure_size(size.width, size.height);
            }
            for (x, y, cell) in &cells {
                oracle.apply(*x, *y, cell);
            }
        }
        self.inner.draw(cells.into_iter())
    }

    /// 委托内层：滚动终端底部追加行。
    ///
    /// 功能/输入/输出: 同内层实现
    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    /// 委托内层：隐藏光标。
    ///
    /// 功能/输入/输出: 同内层实现
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    /// 委托内层：显示光标。
    ///
    /// 功能/输入/输出: 同内层实现
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    /// 委托内层：读光标位置（`VirtualBackend` 返回宿主维护值，不查真实终端）。
    ///
    /// 功能/输入/输出: 同内层实现
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }

    /// 委托内层：设光标位置。
    ///
    /// 功能/输入/输出: 同内层实现
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }

    /// 委托内层：清屏。
    ///
    /// 功能/输入/输出: 同内层实现
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    /// 委托内层：清指定区域。
    ///
    /// 功能/输入/输出: 同内层实现
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    /// 委托内层：取尺寸（观测方据此同步帧形状）。
    ///
    /// 功能/输入/输出: 同内层实现
    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }

    /// 委托内层：取窗口尺寸。
    ///
    /// 功能/输入/输出: 同内层实现
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    /// 委托内层：冲刷输出。
    ///
    /// 功能/输入/输出: 同内层实现
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::virtual_terminal::VirtualBackend;
    use ratatui::layout::Rect;
    use ratatui::widgets::{Paragraph, Widget};

    /// 建一条「虚拟终端 + 整帧观测」的 ratatui 链路。
    ///
    /// 功能: 构造带观测句柄的装饰器与 `Terminal`；
    /// 输入: cols/rows — 列行数；
    /// 输出: (终端, 观测句柄)
    fn oracle_terminal(cols: u16, rows: u16) -> (ratatui::Terminal<FrameCapture<VirtualBackend>>, FrameOracle) {
        let oracle = FrameOracle::new(cols, rows);
        let capture = FrameCapture::new(VirtualBackend::new(cols, rows), Some(oracle.clone()));
        let term = ratatui::Terminal::new(capture).expect("建终端");
        (term, oracle)
    }

    /// 同状态两次取帧完全相同（spec: 同状态两次取帧一致）。
    ///
    /// 功能: 同一状态连画两帧，比较两次快照的值相等性；
    /// 输入: 无（40x6 虚拟终端）；
    /// 输出: 断言通过（两帧逐格相等，与取帧次数无关）
    #[test]
    fn same_state_two_frames_identical() {
        let (mut term, oracle) = oracle_terminal(40, 6);
        let paint = |frame: &mut ratatui::Frame| {
            Paragraph::new("hello\nworld")
                .render(frame.area(), frame.buffer_mut());
        };
        term.draw(paint).expect("第一帧");
        let first = oracle.snapshot();
        term.draw(paint).expect("第二帧");
        let second = oracle.snapshot();
        assert_eq!(first, second, "同状态两次取帧应逐格相同");
        assert!(second.contains("hello") && second.contains("world"));
    }

    /// 滚动后不残留已滚出行（spec: 滚动后不残留旧内容）。
    ///
    /// 功能: 先画一组行，再整屏换成另一组行（模拟滚动替换）；
    /// 输入: 无（30x8 虚拟终端）；
    /// 输出: 断言通过（帧内只有新行，旧行一个字都不剩）
    #[test]
    fn scroll_leaves_no_stale_rows() {
        let (mut term, oracle) = oracle_terminal(30, 8);
        let old: String = (0..8).map(|i| format!("OLD-{i}\n")).collect();
        term.draw(|f| Paragraph::new(old.clone()).render(f.area(), f.buffer_mut()))
            .expect("旧帧");
        assert!(oracle.contains("OLD-7"), "旧帧应含旧行");

        let new: String = (0..8).map(|i| format!("NEW-{i}\n")).collect();
        term.draw(|f| Paragraph::new(new.clone()).render(f.area(), f.buffer_mut()))
            .expect("新帧");
        let text = oracle.text();
        assert!(text.contains("NEW-7"), "新帧应含新行: {text:?}");
        assert!(!text.contains("OLD-"), "滚动后不应残留已滚出的行: {text:?}");
    }

    /// 同一行多次重绘取末值（spec: 行覆盖取末值）。
    ///
    /// 功能: 同一次 draw 内把同一行画两遍、随后再单独重画一次；
    /// 输入: 无（20x4 虚拟终端）；
    /// 输出: 断言通过（行只呈现最后一次绘制，而非历次拼接）
    #[test]
    fn same_row_repainted_takes_last_value() {
        let (mut term, oracle) = oracle_terminal(20, 4);
        term.draw(|f| {
            let area = Rect::new(0, 0, 20, 1);
            Paragraph::new("first-pass").render(area, f.buffer_mut());
            Paragraph::new("second-pass").render(area, f.buffer_mut());
        })
        .expect("同帧两次重绘");
        assert_eq!(
            oracle.rows()[0].trim_end(),
            "second-pass",
            "同帧同行应取末值"
        );

        term.draw(|f| {
            Paragraph::new("third-pass").render(Rect::new(0, 0, 20, 1), f.buffer_mut());
        })
        .expect("跨帧重绘");
        assert_eq!(
            oracle.rows()[0].trim_end(),
            "third-pass",
            "跨帧行覆盖同样取末值"
        );
    }

    /// 尺寸由调用方给定（spec: 尺寸由调用方给定 → 下一帧按新尺寸排布）。
    ///
    /// 功能: 建 20x4 → 改虚拟终端尺寸到 30x6 → 再画一帧；
    /// 输入: 无；
    /// 输出: 断言通过（帧形状跟随新尺寸，新内容按新尺寸排布）
    #[test]
    fn size_is_host_controlled_relayouts_next_frame() {
        let (mut term, oracle) = oracle_terminal(20, 4);
        term.draw(|f| Paragraph::new("a").render(f.area(), f.buffer_mut()))
            .expect("旧尺寸帧");
        assert_eq!((oracle.snapshot().width(), oracle.snapshot().height()), (20, 4));

        term.backend_mut()
            .inner
            .set_size(30, 6);
        term.draw(|f| Paragraph::new("wide\nframe").render(f.area(), f.buffer_mut()))
            .expect("新尺寸帧");
        let frame = oracle.snapshot();
        assert_eq!((frame.width(), frame.height()), (30, 6), "帧形状应跟随新尺寸");
        assert!(frame.contains("wide"), "新尺寸帧应含新内容: {:?}", frame.text());
    }

    /// 新终端复用句柄不残留上一终端内容（串屏回归）。
    ///
    /// 功能: 终端 A 画满文字 → 同一句柄给新终端 B（前帧空白）→ B 只画少量
    ///       文字 → 取帧；
    /// 输入: 无（30x4 虚拟终端 × 2）；
    /// 输出: 断言通过（帧里只有 B 的内容，A 的字一个不剩）
    #[test]
    fn reused_handle_does_not_inherit_previous_terminal() {
        let oracle = FrameOracle::new(30, 4);
        let mut term_a =
            ratatui::Terminal::new(FrameCapture::new(VirtualBackend::new(30, 4), Some(oracle.clone())))
                .expect("终端 A");
        term_a
            .draw(|f| Paragraph::new("AAAAAAAAAA\nBBBBBBBBBB").render(f.area(), f.buffer_mut()))
            .expect("A 画帧");
        assert!(oracle.contains("AAAAAAAAAA"), "A 的内容应已入帧");
        drop(term_a);

        // 同一句柄交给新终端：构造时必须清空（新终端首帧只发非空格子）。
        let mut term_b =
            ratatui::Terminal::new(FrameCapture::new(VirtualBackend::new(30, 4), Some(oracle.clone())))
                .expect("终端 B");
        term_b
            .draw(|f| Paragraph::new("only-b").render(f.area(), f.buffer_mut()))
            .expect("B 画帧");
        let text = oracle.text();
        assert!(text.contains("only-b"), "应含新终端内容: {text:?}");
        assert!(!text.contains('A') && !text.contains('B'), "不得残留上一终端内容: {text:?}");
    }

    /// 宽字符尾列不留残字（diff 跳过尾列的回归）。
    ///
    /// 功能: 先画一行 ASCII，再用中日韩宽字覆盖同一行；
    /// 输入: 无（20x2 虚拟终端）；
    /// 输出: 断言通过（行文本恰为宽字内容，后面不拖旧 ASCII 残字）
    #[test]
    fn wide_char_clears_trailing_column() {
        let (mut term, oracle) = oracle_terminal(20, 2);
        term.draw(|f| Paragraph::new("abcdefghijkl").render(Rect::new(0, 0, 20, 1), f.buffer_mut()))
            .expect("ASCII 帧");
        term.draw(|f| Paragraph::new("反馈信息").render(Rect::new(0, 0, 20, 1), f.buffer_mut()))
            .expect("宽字帧");
        let row = oracle.rows()[0].clone();
        assert!(row.starts_with("反馈信息"), "行首应为宽字: {row:?}");
        assert!(
            !row.contains('j') && !row.contains('k') && !row.contains('l'),
            "宽字尾列不得残留旧 ASCII: {row:?}"
        );
    }

    /// 透传形态不叠帧（`oracle = None`）。
    ///
    /// 功能: 不注入句柄时照常绘制、不产出帧；
    /// 输入: 无（10x3 虚拟终端）；
    /// 输出: 断言通过（绘制成功且无观测句柄）
    #[test]
    fn passthrough_without_oracle() {
        let capture = FrameCapture::new(VirtualBackend::new(10, 3), None);
        assert!(capture.oracle().is_none(), "未注入句柄应为透传形态");
        let mut term = ratatui::Terminal::new(capture).expect("建终端");
        term.draw(|f| Paragraph::new("x").render(f.area(), f.buffer_mut()))
            .expect("透传绘制成功");
    }
}
