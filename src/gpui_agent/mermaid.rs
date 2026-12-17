//! mermaid 围栏 → 矢量图（change add-gpui-mermaid-rendering，design D2/D5/D7/D8）。
//!
//! 本模块是**无 gpui 类型依赖**的纯逻辑层：输入 mermaid 源码 + 可用宽度 +
//! 主题二值，输出 resvg-safe SVG 文本与视框尺寸；任何失败都归入 [`Fallback`]，
//! 由调用方回落原生代码块显示源码（spec「画不了就保留原文的回退语义」）。
//!
//! 出图固定走 `merman` 的 `SvgPipeline::resvg_safe()`（D1 决策门实测：默认
//! Parity 管线在 usvg 下丢全部 `<foreignObject>` 标签，只剩空框）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use gpui_kit::base::markdown_ast as mdast;
use merman::svg::SvgPipeline;
use merman::theme::{Appearance, BuiltinPreset};
use merman::{RenderError, Renderer};

/// 可读缩放下限：可用宽度 / 图视框宽 < 该值即判定"缩到看不清"，回退原文。
///
/// 矢量图虽可无损缩放，但 14px 标签缩到 0.5 倍（约 7px）已难辨认，
/// 此时给源码比给一张糊图更有用（spec：只要"能看懂图"）。
pub(crate) const MIN_READABLE_SCALE: f32 = 0.5;

/// mermaid 渲染主题二值（D7：跟随 gpui 明暗，不逐色对齐 pi-shell palette）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum MermaidTheme {
    /// 浅色外观（gpui `ThemeMode::Light`）。
    Light,
    /// 深色外观（gpui `ThemeMode::Dark`）。
    Dark,
}

impl MermaidTheme {
    /// 按 gpui 主题明暗标记选主题（二值映射，可单测）。
    ///
    /// 输入: is_dark — gpui 当前主题是否暗色；
    /// 输出: 暗色 → `Dark`，否则 `Light`
    pub(crate) fn from_dark(is_dark: bool) -> Self {
        if is_dark { Self::Dark } else { Self::Light }
    }

    /// 映射到 merman 主题外观（二值一一对应，可单测）。
    ///
    /// 输入: 无（读 self）；
    /// 输出: `Appearance::Light` / `Appearance::Dark`
    pub(crate) fn appearance(self) -> Appearance {
        match self {
            Self::Light => Appearance::Light,
            Self::Dark => Appearance::Dark,
        }
    }
}

/// 回退类别（D8）：任何一类都让调用方回落原生代码块显示源码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// 无图 / 图种未编入（mermaid 解析不出图，或该图族不在精简 feature 配方内）。
    Unsupported,
    /// 源码畸形/语法错误。
    Invalid,
    /// 资源超限，或缩放到可读阈值以下放不进可用宽度。
    TooWide,
    /// 其他未分类失败（含渲染器构建失败与视框解析失败）。
    Other,
}

/// 渲染产物：resvg-safe SVG 文本 + 视框尺寸。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Art {
    /// SVG 文本（`<svg … viewBox="…">` 开头，可直接喂 gpui `svg().data(bytes)`）。
    pub(crate) svg: String,
    /// 视框宽（取自 `viewBox` 第 3 项，单位 px，原始未缩放尺寸）。
    pub(crate) width: f32,
    /// 视框高（取自 `viewBox` 第 4 项，单位 px，原始未缩放尺寸）。
    pub(crate) height: f32,
}

/// 按主题取进程级复用的 merman 渲染器（钉 `resvg_safe` 管线 + Studio 主题预设）。
///
/// 输入: theme — 主题二值；
/// 输出: 复用的 `Renderer` 引用（首次调用初始化，失败缓存为 None）或
///       `Fallback::Other`（构建失败不 panic）
fn renderer(theme: MermaidTheme) -> Result<&'static Renderer, Fallback> {
    static LIGHT: OnceLock<Option<Renderer>> = OnceLock::new();
    static DARK: OnceLock<Option<Renderer>> = OnceLock::new();
    let slot = match theme {
        MermaidTheme::Light => &LIGHT,
        MermaidTheme::Dark => &DARK,
    };
    slot.get_or_init(|| {
        Renderer::builder()
            .with_theme_preset(BuiltinPreset::Studio, Some(theme.appearance()))
            .with_svg_pipeline(SvgPipeline::resvg_safe())
            .build()
            .ok()
    })
    .as_ref()
    .ok_or(Fallback::Other)
}

/// 把 merman 渲染错误归入回退类别（D8 集中分类点，纯函数可单测）。
///
/// 输入: err — merman 渲染错误；
/// 输出: 对应 [`Fallback`] 类别（不区分优先级，一律视为"回退原文"）
pub(crate) fn classify(err: &RenderError) -> Fallback {
    match err {
        RenderError::NoDiagram => Fallback::Unsupported,
        RenderError::UnsupportedTarget(_) => Fallback::Unsupported,
        RenderError::Parse(_) | RenderError::Theme(_) => Fallback::Invalid,
        RenderError::ResourceLimitExceeded(_) => Fallback::TooWide,
        RenderError::RuntimePolicy(_)
        | RenderError::Svg(_)
        | RenderError::SvgEnvironment(_)
        | RenderError::TargetAdmission(_)
        | RenderError::Cancelled(_)
        | RenderError::PortabilityUnavailableForTarget { .. } => Fallback::Other,
        _ => Fallback::Other,
    }
}

/// 从 SVG 根标签的 `viewBox="minX minY w h"` 解析视框宽高。
///
/// 输入: svg — SVG 文本（只扫首 1024 字节内的根标签属性）；
/// 输出: `Some((宽, 高))`（两值均为正且有限），否则 `None`
pub(crate) fn parse_view_box(svg: &str) -> Option<(f32, f32)> {
    let head = &svg[..svg.len().min(1024)];
    let start = head.find("viewBox=\"")? + "viewBox=\"".len();
    let rest = &head[start..];
    let end = rest.find('"')?;
    let nums: Vec<f32> = rest[..end]
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() != 4 {
        return None;
    }
    let (w, h) = (nums[2], nums[3]);
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
}

/// 渲染一条 mermaid 源码为矢量图产物（纯函数 + 进程级渲染器缓存）。
///
/// 输入: src — 围栏内的 mermaid 源码（不含 ``` 围栏）；
///       available_width — 可用宽度（px，需为正有限值）；
///       theme — 主题二值；
/// 输出: `Ok(Art)` — resvg-safe SVG 与视框尺寸；
///       `Err(Fallback)` — 无图/畸形/资源超限/缩到可读阈值以下（调用方回落原文），
///       任何失败都不 panic
pub(crate) fn render_mermaid(
    src: &str,
    available_width: f32,
    theme: MermaidTheme,
) -> Result<Art, Fallback> {
    if src.trim().is_empty() {
        return Err(Fallback::Unsupported);
    }
    if !(available_width.is_finite() && available_width > 0.0) {
        return Err(Fallback::TooWide);
    }
    let renderer = renderer(theme)?;
    let out = renderer.render_svg(src).map_err(|e| classify(&e))?;
    let svg = out.svg().to_string();
    let (width, height) = parse_view_box(&svg).ok_or(Fallback::Other)?;
    if available_width / width < MIN_READABLE_SCALE {
        return Err(Fallback::TooWide);
    }
    Ok(Art { svg, width, height })
}

/// 缓存键：源码 + 量化到整数像素的可用宽度 + 主题。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ArtKey {
    /// mermaid 源码（围栏内文本）。
    src: String,
    /// 可用宽度（四舍五入到 px；避免亚像素抖动导致反复重渲染）。
    width_px: u32,
    /// 主题二值（含主题 → 切换主题自然失效重渲染，spec「主题切换一致性」）。
    theme: MermaidTheme,
}

/// mermaid 渲染结果缓存（键 = 源码 + 宽度 + 主题；随条目生命周期持有与释放）。
///
/// 挂在调用方状态上，流式每帧重复取同一键时复用结果（spec「渲染结果缓存与流式开销」）；
/// 条目移除后由 [`MermaidCache::retain_live`] 对账释放，避免无界增长。
#[derive(Debug, Default)]
pub(crate) struct MermaidCache {
    /// 已渲染结果表（含失败结果——同一畸形源码不反复重渲染）。
    entries: HashMap<ArtKey, Result<Arc<Art>, Fallback>>,
    /// 真实触发渲染的次数（缓存未命中次数；测试观测点）。
    renders: u64,
    /// 缓存命中次数（测试观测点）。
    hits: u64,
}

impl MermaidCache {
    /// 取缓存结果，未命中时调用 [`render_mermaid`] 渲染并写入。
    ///
    /// 输入: src — mermaid 源码；width — 可用宽度（px，四舍五入后作键）；
    ///       theme — 主题二值；
    /// 输出: `Ok(Arc<Art>)` 或 `Err(Fallback)`（失败结果同样缓存）；未命中时
    ///       真实渲染一次，命中不重渲染
    pub(crate) fn get_or_render(
        &mut self,
        src: &str,
        width: f32,
        theme: MermaidTheme,
    ) -> Result<Arc<Art>, Fallback> {
        let key = ArtKey {
            src: src.to_string(),
            width_px: if width.is_finite() && width > 0.0 {
                width.round() as u32
            } else {
                0
            },
            theme,
        };
        if let Some(hit) = self.entries.get(&key) {
            self.hits += 1;
            return hit.clone();
        }
        self.renders += 1;
        let result = render_mermaid(src, width, theme).map(Arc::new);
        self.entries.insert(key, result.clone());
        result
    }

    /// 按"仍存活的 mermaid 源码集合"对账，释放已消失条目的缓存。
    ///
    /// 输入: live_sources — 当前会话条目里仍存在的 mermaid 源码集合；
    /// 输出: 无返回；不在集合中的缓存条目（含失败结果）全部移除
    pub(crate) fn retain_live(&mut self, live_sources: &HashSet<String>) {
        self.entries.retain(|k, _| live_sources.contains(&k.src));
    }

    /// 当前缓存条目数（测试与对账观测点）。
    ///
    /// 输入: 无（读 self）；
    /// 输出: 缓存条目数
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// 真实渲染次数（缓存未命中次数）。
    ///
    /// 输入: 无（读 self）；
    /// 输出: 累计未命中渲染次数
    #[cfg(test)]
    pub(crate) fn renders(&self) -> u64 {
        self.renders
    }

    /// 缓存命中次数。
    ///
    /// 输入: 无（读 self）；
    /// 输出: 累计命中次数
    #[cfg(test)]
    pub(crate) fn hits(&self) -> u64 {
        self.hits
    }
}

/// 命中的 mermaid 围栏内容（mdast 解析纯逻辑产物）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MermaidBlock {
    /// 围栏内源码（不含围栏行，喂 [`render_mermaid`]）。
    pub(crate) src: String,
    /// 围栏原文（含 ```` ```mermaid ```` 与闭合行；选区/复制保真用）。
    pub(crate) fenced: String,
}

/// 判断一段围栏切片是否闭合（末个非空行是同字符、≥ 开围栏长度的围栏行）。
///
/// 输入: slice — mdast Code 节点的源切片（含开围栏行）；
/// 输出: 闭合为 true；开围栏不足 3 字符、非 '`'/'~'、无后续行或不闭合为 false
pub(crate) fn fence_is_closed(slice: &str) -> bool {
    let mut lines = slice.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    let first = first.trim_start();
    let Some(ch) = first.chars().next() else {
        return false;
    };
    if ch != '`' && ch != '~' {
        return false;
    }
    let open_len = first.chars().take_while(|c| *c == ch).count();
    if open_len < 3 {
        return false;
    }
    let Some(last) = lines.rev().find(|l| !l.trim().is_empty()) else {
        return false;
    };
    let last = last.trim();
    last.chars().count() >= open_len && last.chars().all(|c| c == ch)
}

/// 判断节点起始行是否为顶层位置（行首到节点起点仅 ≤ 3 个空白）。
///
/// 输入: source — 当前解析片段源文本；start — 节点起始字节偏移；
/// 输出: 顶层返回 Some(前缀长度)，引用块（`> `）/列表（`- `、`1. `）等返回 None
fn top_level_prefix_len(source: &str, start: usize) -> Option<usize> {
    if start > source.len() || !source.is_char_boundary(start) {
        return None;
    }
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let prefix = &source[line_start..start];
    (prefix.len() <= 3 && prefix.chars().all(|c| c == ' ' || c == '\t')).then_some(prefix.len())
}

/// 解析 mdast 块节点：仅接受**顶层**且**已闭合**的 ```` ```mermaid ```` 围栏。
///
/// 输入: node — mdast 块节点；source — 当前解析片段源文本（与 node 位置同坐标系）；
/// 输出: 命中时 `Some(MermaidBlock)`；语言不是 mermaid（大小写不敏感，
///       允许 `mermaid title=x` 这类带 meta 的写）、非顶层（引用块/列表内）、
///       围栏未闭合（流式中）一律 `None`—由调用方走原生代码块
pub(crate) fn parse_fence(node: &mdast::Node, source: &str) -> Option<MermaidBlock> {
    let mdast::Node::Code(code) = node else {
        return None;
    };
    let lang = code.lang.as_deref()?;
    if !lang.eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let pos = code.position.clone()?;
    top_level_prefix_len(source, pos.start.offset)?;
    let fenced = source.get(pos.start.offset..pos.end.offset)?.to_string();
    if !fence_is_closed(&fenced) {
        return None;
    }
    Some(MermaidBlock {
        src: code.value.clone(),
        fenced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 样例流程图源码（多节点多标签，覆盖标签渲染路径）。
    const FLOW: &str =
        "flowchart LR\n  A[Start] --> B{Decision}\n  B -->|yes| C[OK]\n  C --> E[End]\n";

    /// 正常流程图渲染出 resvg-safe SVG：有标签无 foreignObject，视框尺寸正确。
    ///
    /// 输入: 无（固定样例）；输出: 断言通过即 Ok
    #[test]
    fn renders_flowchart_as_resvg_safe_svg() {
        let art = render_mermaid(FLOW, 800.0, MermaidTheme::Light).expect("流程图应渲染成功");
        assert!(art.svg.starts_with("<svg"), "应为 SVG 文本");
        assert!(
            !art.svg.contains("<foreignObject"),
            "resvg_safe 管线不应留 foreignObject（usvg 会丢标签）"
        );
        assert!(art.svg.contains("Start"), "节点标签应以 text 形式保留");
        assert!(art.width > 0.0 && art.height > 0.0);
    }

    /// 畸形源码回退为 Invalid（不 panic、不返回半张图）。
    ///
    /// 输入: 无（固定畸形样例）；输出: 断言通过即 Ok
    #[test]
    fn malformed_source_falls_back_to_invalid() {
        let err = render_mermaid("flowchart LR\n  A -->>", 800.0, MermaidTheme::Light)
            .expect_err("畸形源码应回退");
        assert!(
            matches!(err, Fallback::Invalid | Fallback::Unsupported),
            "得到 {err:?}"
        );
    }

    /// 未编入的图种 / 无图文本回退为 Unsupported 或 Invalid。
    ///
    /// 输入: 无（gitGraph 未在精简 feature 配方内）；输出: 断言通过即 Ok
    #[test]
    fn unsupported_diagram_falls_back() {
        let err = render_mermaid(
            "gitGraph\n  commit\n  branch dev\n",
            800.0,
            MermaidTheme::Light,
        )
        .expect_err("未编入图种应回退");
        assert!(
            matches!(err, Fallback::Unsupported | Fallback::Invalid),
            "得到 {err:?}"
        );
        let err = render_mermaid("   \n", 800.0, MermaidTheme::Light).expect_err("空源码应回退");
        assert_eq!(err, Fallback::Unsupported);
    }

    /// 可用宽度过窄（缩放比低于可读阈值）回退为 TooWide，宽度非法同样回退。
    ///
    /// 输入: 无（固定样例 + 极小宽度）；输出: 断言通过即 Ok
    #[test]
    fn too_narrow_width_falls_back() {
        let err = render_mermaid(FLOW, 40.0, MermaidTheme::Light).expect_err("过窄应回退");
        assert_eq!(err, Fallback::TooWide);
        assert_eq!(
            render_mermaid(FLOW, 0.0, MermaidTheme::Light).expect_err("零宽应回退"),
            Fallback::TooWide
        );
    }

    /// 主题二值映射：Light/Dark 各落到对应 Appearance，且产出的 SVG 配色不同。
    ///
    /// 输入: 无（固定样例双主题）；输出: 断言通过即 Ok
    #[test]
    fn theme_maps_to_appearance_and_changes_svg() {
        assert_eq!(MermaidTheme::Light.appearance(), Appearance::Light);
        assert_eq!(MermaidTheme::Dark.appearance(), Appearance::Dark);
        let light = render_mermaid(FLOW, 800.0, MermaidTheme::Light).expect("浅色应成功");
        let dark = render_mermaid(FLOW, 800.0, MermaidTheme::Dark).expect("深色应成功");
        assert_ne!(light.svg, dark.svg, "两主题产出的 SVG 配色应不同");
        assert!(light.width > 0.0 && light.height > 0.0, "浅色视框应为正");
        assert!(dark.width > 0.0 && dark.height > 0.0, "深色视框应为正");
    }

    /// viewBox 解析：正常、缺属性、数值不足、非正数均按预期。
    ///
    /// 输入: 无（内联 SVG 片段）；输出: 断言通过即 Ok
    #[test]
    fn parses_view_box() {
        assert_eq!(
            parse_view_box("<svg viewBox=\"4 4 822.74 187\">"),
            Some((822.74, 187.0))
        );
        assert_eq!(
            parse_view_box("<svg viewBox=\"0,0,10,20\">"),
            Some((10.0, 20.0))
        );
        assert_eq!(parse_view_box("<svg width=\"10\">"), None);
        assert_eq!(parse_view_box("<svg viewBox=\"0 0 10\">"), None);
        assert_eq!(parse_view_box("<svg viewBox=\"0 0 0 10\">"), None);
    }

    /// 缓存命中不重复渲染；宽度抖动（同整数 px）仍命中。
    ///
    /// 输入: 无（固定样例两次查询）；输出: 断言通过即 Ok
    #[test]
    fn cache_hits_do_not_rerender() {
        let mut cache = MermaidCache::default();
        let a = cache
            .get_or_render(FLOW, 800.0, MermaidTheme::Light)
            .expect("首次渲染成功");
        let b = cache
            .get_or_render(FLOW, 800.2, MermaidTheme::Light)
            .expect("命中成功");
        assert!(Arc::ptr_eq(&a, &b), "同键应返回同一份缓存");
        assert_eq!(cache.renders(), 1, "只应真实渲染一次");
        assert_eq!(cache.hits(), 1);
        assert_eq!(cache.len(), 1);
    }

    /// 主题进缓存键：切换主题后重渲染（不返回旧配色结果）。
    ///
    /// 输入: 无（同源码两主题）；输出: 断言通过即 Ok
    #[test]
    fn cache_key_includes_theme() {
        let mut cache = MermaidCache::default();
        let light = cache
            .get_or_render(FLOW, 800.0, MermaidTheme::Light)
            .expect("浅色成功");
        let dark = cache
            .get_or_render(FLOW, 800.0, MermaidTheme::Dark)
            .expect("深色成功");
        assert!(!Arc::ptr_eq(&light, &dark), "不同主题应各自缓存");
        assert_ne!(light.svg, dark.svg);
        assert_eq!(cache.renders(), 2);
        assert_eq!(cache.len(), 2);
    }

    /// 条目移除后对账释放缓存（含失败结果），存活条目保留。
    ///
    /// 输入: 无（两条源码 + 一条存活集合）；输出: 断言通过即 Ok
    #[test]
    fn retain_live_releases_removed_entries() {
        let mut cache = MermaidCache::default();
        cache
            .get_or_render(FLOW, 800.0, MermaidTheme::Light)
            .expect("渲染成功");
        cache
            .get_or_render("flowchart TD\n  X --> Y\n", 800.0, MermaidTheme::Light)
            .expect("渲染成功");
        cache
            .get_or_render("flowchart LR\n  A -->>", 800.0, MermaidTheme::Light)
            .ok();
        assert_eq!(cache.len(), 3);
        let live: HashSet<String> = [FLOW.to_string()].into_iter().collect();
        cache.retain_live(&live);
        assert_eq!(cache.len(), 1, "只应剩存活条目");
    }

    /// 用 gpui-kit 携带的 mdast 解析器解析一段 markdown，返回首个 Code 节点。
    ///
    /// 输入: markdown 源文本；
    /// 输出: 首个子节点（用例均以围栏开头，故即 Code 节点）
    fn first_child(src: &str) -> mdast::Node {
        let root = markdown::to_mdast(src, &markdown::ParseOptions::gfm()).expect("gfm 解析应成功");
        root.children()
            .and_then(|c| c.first().cloned())
            .expect("应有子节点")
    }

    /// 顶层已闭合的 ```mermaid 围栏被识别：带围栏原文与去围栏源码。
    ///
    /// 输入: 无（内联 markdown）；输出: 断言通过即 Ok
    #[test]
    fn fence_accepts_closed_top_level_mermaid() {
        let src = "```mermaid\nflowchart LR\n  A-->B\n```\n";
        let node = first_child(src);
        let block = parse_fence(&node, src).expect("顶层已闭合围栏应命中");
        assert_eq!(block.src, "flowchart LR\n  A-->B");
        assert_eq!(block.fenced, "```mermaid\nflowchart LR\n  A-->B\n```");
    }

    /// 语言名大小写不敏感；带 meta 的 `mermaid title=x` 同样命中。
    ///
    /// 输入: 无（内联 markdown）；输出: 断言通过即 Ok
    #[test]
    fn fence_lang_is_case_insensitive_with_meta() {
        let src = "```MERMAID title=x\nflowchart LR\n  A-->B\n```\n";
        let node = first_child(src);
        let block = parse_fence(&node, src).expect("大写 + meta 应命中");
        assert_eq!(block.src, "flowchart LR\n  A-->B");
    }

    /// 未闭合围栏（流式中）不命中，由原生代码块显示已到达的源码。
    ///
    /// 输入: 无（内联 markdown）；输出: 断言通过即 Ok
    #[test]
    fn fence_rejects_unclosed_for_streaming() {
        let src = "```mermaid\nflowchart LR\n  A-->B\n";
        let node = first_child(src);
        assert!(parse_fence(&node, src).is_none(), "未闭合围栏不应命中");
    }

    /// 非顶层（引用块/列表内）与非 mermaid 围栏不命中。
    ///
    /// 输入: 无（内联 markdown）；输出: 断言通过即 Ok
    #[test]
    fn fence_rejects_nested_and_other_langs() {
        let quote = "> ```mermaid\n> flowchart LR\n>   A-->B\n> ```\n";
        let root = markdown::to_mdast(quote, &markdown::ParseOptions::gfm()).expect("解析应成功");
        let mut nested = Vec::new();
        collect_code(&root, &mut nested);
        assert_eq!(nested.len(), 1);
        assert!(
            parse_fence(&nested[0], quote).is_none(),
            "引用块内围栏不应命中"
        );

        let list = "- ```mermaid\n  flowchart LR\n  A-->B\n  ```\n";
        let root = markdown::to_mdast(list, &markdown::ParseOptions::gfm()).expect("解析应成功");
        let mut nested = Vec::new();
        collect_code(&root, &mut nested);
        assert_eq!(nested.len(), 1);
        assert!(
            parse_fence(&nested[0], list).is_none(),
            "列表内围栏不应命中"
        );

        let other = "```rust\nfn main() {}\n```\n";
        let node = first_child(other);
        assert!(
            parse_fence(&node, other).is_none(),
            "非 mermaid 围栏不应命中"
        );
    }

    /// 围栏闭合判定：四反围栏包三反围栏仍闭合，单行/无闭围栏为未闭合。
    ///
    /// 输入: 无（内联切片）；输出: 断言通过即 Ok
    #[test]
    fn fence_closure_rules() {
        assert!(fence_is_closed("```mermaid\nA-->B\n```"));
        assert!(fence_is_closed("````mermaid\n```\nA-->B\n````"));
        assert!(!fence_is_closed("```mermaid\nA-->B\n"));
        assert!(!fence_is_closed("```mermaid"));
        assert!(!fence_is_closed("```mermaid\nA-->B\n~~"));
    }

    /// 递归收集 mdast 树里的所有 Code 节点（嵌套用例辅助）。
    ///
    /// 输入: node — mdast 节点；out — 收集目标；
    /// 输出: 无返回；命中 Code 节点追加到 out
    fn collect_code(node: &mdast::Node, out: &mut Vec<mdast::Node>) {
        if let mdast::Node::Code(_) = node {
            out.push(node.clone());
        }
        if let Some(children) = node.children() {
            for child in children {
                collect_code(child, out);
            }
        }
    }
}
