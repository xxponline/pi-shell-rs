//! pi skill 调用消息块的纯逻辑解析（与终端/渲染无关）。
//!
//! 对齐 pi `parseSkillBlock` 的整条消息锚定语义：用户 `/skill:<name> args`
//! 经核心展开为 `<skill name="..." location="...">...</skill>`，渲染层据此
//! 拆出技能块与追加的用户文本。

/// 从用户消息文本解析出的 skill 调用块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillBlock {
    /// 技能名称（`name="..."`，非空且不含双引号）。
    pub name: String,
    /// 技能文件位置（`location="..."`，非空且不含双引号）。
    pub location: String,
    /// 技能正文（开标签换行之后、闭标记 `\n</skill>` 之前的原始文本）。
    pub content: String,
    /// 闭标记后 `\n\n` 分隔的追加用户文本；缺省或 trim 后为空时为 `None`。
    pub user_message: Option<String>,
}

/// 解析整条用户消息中的 pi skill 块。
///
/// 输入: `text` — 用户消息全文（必须是整条格式：以
///       `<skill name="..." location="...">\n` 开头，以 `\n</skill>` 结束，
///       其后只能为空或 `\n\n` + 非空用户文本）
/// 输出: `Some(ParsedSkillBlock)` — 命中时返回名称/位置/正文与可选的追加
///       用户文本（`trim` 后非空）；`None` — 非整条锚定、标签畸形、
///       `name`/`location` 为空、content 内含闭标记时按 pi 非贪婪回溯语义
///       取最早满足结尾条件的闭标记；尾部仅有空白时归为 `None`
pub fn parse_skill_block(text: &str) -> Option<ParsedSkillBlock> {
    parse_skill_block_inner(text)
}

/// `parse_skill_block` 的实现体：手写标签解析 + 闭标记回溯扫描。
///
/// 输入: `text` — 待解析消息全文；
/// 输出: 命中返回解析结果，否则 `None`
fn parse_skill_block_inner(text: &str) -> Option<ParsedSkillBlock> {
    let rest = text.strip_prefix("<skill name=\"")?;
    let name_end = rest.find('"')?;
    if name_end == 0 {
        return None;
    }
    let name = &rest[..name_end];
    let rest = rest[name_end + 1..].strip_prefix(" location=\"")?;
    let location_end = rest.find('"')?;
    if location_end == 0 {
        return None;
    }
    let location = &rest[..location_end];
    let rest = rest[location_end + 1..].strip_prefix(">\n")?;

    const CLOSE: &str = "\n</skill>";
    let mut search_from = 0usize;
    while let Some(rel) = rest[search_from..].find(CLOSE) {
        let close_at = search_from + rel;
        let after = &rest[close_at + CLOSE.len()..];
        let user_message = if after.is_empty() {
            None
        } else if let Some(tail) = after.strip_prefix("\n\n") {
            if tail.is_empty() {
                // 正则 `(?:\n\n([\s\S]+))?` 要求 `\n\n` 后至少一个字符；
                // `\n\n` 结尾不命中也无后续闭标记可回溯。
                return None;
            }
            let trimmed = tail.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        } else {
            // 闭标记后既非结尾也非 `\n\n<text>`：按非贪婪回溯尝试后续闭标记。
            search_from = close_at + CLOSE.len();
            continue;
        };
        return Some(ParsedSkillBlock {
            name: name.to_string(),
            location: location.to_string(),
            content: rest[..close_at].to_string(),
            user_message,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造标准 skill 块文本（便于边界用例复用）。
    ///
    /// 输入: body — 技能正文；args — 可选追加文本（None 不加 `\n\n`）；
    /// 输出: 完整 `<skill ...>` 消息字符串
    fn block(body: &str, args: Option<&str>) -> String {
        let mut s = format!(
            "<skill name=\"deploy\" location=\"/skills/deploy/SKILL.md\">\n{body}\n</skill>"
        );
        if let Some(args) = args {
            s.push_str("\n\n");
            s.push_str(args);
        }
        s
    }

    /// 任务 1.2：标准无 args / 有 args / trim 语义。
    #[test]
    fn parse_skill_block_without_and_with_args_and_trim() {
        let parsed = parse_skill_block(&block("Run the script.", None)).expect("无 args 命中");
        assert_eq!(parsed.name, "deploy");
        assert_eq!(parsed.location, "/skills/deploy/SKILL.md");
        assert_eq!(parsed.content, "Run the script.");
        assert_eq!(parsed.user_message, None);

        let parsed =
            parse_skill_block(&block("Run the script.", Some("  now please \n"))).expect("有 args");
        assert_eq!(parsed.content, "Run the script.");
        assert_eq!(parsed.user_message.as_deref(), Some("now please"));

        let parsed =
            parse_skill_block(&block("Run the script.", Some("now please"))).expect("原样 args");
        assert_eq!(parsed.user_message.as_deref(), Some("now please"));
    }

    /// 任务 1.2：空尾随文本/纯空白 args 归 None；空 content 可解析。
    #[test]
    fn parse_skill_block_empty_or_whitespace_tail_and_empty_content() {
        let mut s = block("body", None);
        s.push_str("\n\n");
        assert_eq!(parse_skill_block(&s), None, "\n\n 后必须至少一个字符");

        assert_eq!(
            parse_skill_block(&block("body", Some("   \t\n"))),
            Some(ParsedSkillBlock {
                name: "deploy".into(),
                location: "/skills/deploy/SKILL.md".into(),
                content: "body".into(),
                user_message: None,
            })
        );

        let empty = "<skill name=\"a\" location=\"b\">\n\n</skill>";
        let parsed = parse_skill_block(empty).expect("空 content 命中");
        assert_eq!(parsed.content, "");
        assert_eq!(parsed.user_message, None);
    }

    /// 任务 1.2：content 内含闭标记时按非贪婪回溯选择可行闭标记。
    #[test]
    fn parse_skill_block_backtracks_when_content_contains_close_marker() {
        // 候选闭标记后是单个 `\n`（非法残余），回溯到真正末尾闭标记。
        let s = "<skill name=\"a\" location=\"b\">\na\n</skill>\nb\n</skill>";
        let parsed = parse_skill_block(s).expect("回溯命中");
        assert_eq!(parsed.content, "a\n</skill>\nb");
        assert_eq!(parsed.user_message, None);

        // 候选闭标记后是 `\n\n` + 非空：按最早闭标记切分（args 可再含闭标记）。
        let s = "<skill name=\"a\" location=\"b\">\na\n</skill>\n\nb\n</skill>";
        let parsed = parse_skill_block(s).expect("最早可行闭标记");
        assert_eq!(parsed.content, "a");
        assert_eq!(parsed.user_message.as_deref(), Some("b\n</skill>"));
    }

    /// 任务 1.2：整条锚定——前后普通文字、畸形标签/空 name/location 不命中。
    #[test]
    fn parse_skill_block_rejects_non_anchored_and_malformed_blocks() {
        let base = block("body", None);
        assert_eq!(parse_skill_block(&format!("prefix\n{base}")), None);
        assert_eq!(parse_skill_block(&format!("{base}\nsuffix")), None);
        assert_eq!(parse_skill_block(&format!("{base}\n")), None);
        assert_eq!(parse_skill_block(&format!(" {base}")), None);

        assert_eq!(
            parse_skill_block("<skill name=\"\" location=\"b\">\nbody\n</skill>"),
            None
        );
        assert_eq!(
            parse_skill_block("<skill name=\"a\" location=\"\">\nbody\n</skill>"),
            None
        );
        assert_eq!(
            parse_skill_block("<skill name=\"a\" location=\"b\">body\n</skill>"),
            None,
            "开标签后必须紧跟 \\n"
        );
        assert_eq!(
            parse_skill_block("<skill name=\"a\" location=\"b\">\nbody</skill>"),
            None,
            "闭标记前必须有 \\n"
        );
        assert_eq!(
            parse_skill_block("<skill name=\"a\" location=\"b\">\nbody\n</skill> "),
            None,
            "闭标记后不可有普通文本"
        );
        let parsed =
            parse_skill_block("<skill name=\"a\" location=\"b\">\nbody\n</skill>\n\n\n")
                .expect("纯空白尾随仍命中（trim 后 user_message=None）");
        assert_eq!(parsed.user_message, None);
        assert_eq!(parse_skill_block("plain"), None);
    }

    /// 任务 1.2：name/location 可含空格等非引号字符，但不接受额外引号。
    #[test]
    fn parse_skill_block_name_and_location_accept_non_quote_until_quote() {
        let s = "<skill name=\"my skill\" location=\"/a b/SKILL.md\">\nbody\n</skill>";
        let parsed = parse_skill_block(s).expect("非引号字符命中");
        assert_eq!(parsed.name, "my skill");
        assert_eq!(parsed.location, "/a b/SKILL.md");

        let parsed =
            parse_skill_block("<skill name=\"a\" location=\"b\">\nbody\n</skill>\n\nx\n\n")
                .expect("带空白 args 仍命中");
        assert_eq!(parsed.user_message.as_deref(), Some("x"));
    }
}
