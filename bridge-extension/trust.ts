// 项目信任状态报告扩展（change `trust-visibility-and-approve` design D1/D2/D3），
// 兼任 `/reload` 驱动命令宿主（change `reload-pi-resources-via-extension` design D2：
// 本扩展是唯一「三种运行形态都注入、不依赖工具桥」的扩展，命令寄宿于此免改装配点）。
//
// 为什么需要它：RPC 模式没有交互式信任选择器（pi `main.ts` 的
// `hasUI: isInitialRuntime && trustPromptMode === "interactive"` 恒为假），未信任时
// pi 静默跳过 `.pi/*` 资源且 `get_state` 不回报信任状态。壳若自行推断就要复刻 pi 的
// 整条判定链（资源探测 / trust.json 最近祖先 / defaultProjectTrust / 进程缓存），
// 因此这里直接取 pi 的权威值 `ctx.isProjectTrusted()` 并回报。
//
// 约定（壳侧 `src/rpc/trust.rs` / `src/app/mod.rs` 同源）：
//   状态格 key   pi-shell-trust
//   状态格文本   "trusted" | "untrusted"（机器记号，壳侧决定显示文案）
//
// 取值时机必须是 `session_start`：扩展 factory 运行期 `isProjectTrustedFn` 还是
// 默认 `() => true`、`ui` 还是 noOpUIContext（pi `core/extensions/runner.ts`），
// 那时取值必然出错。`/reload` 会再 emit `session_start`，天然覆盖重载刷新。

/** 状态格 key（与壳侧 `TRUST_STATUS_KEY` 逐字一致）。 */
const STATUS_KEY = "pi-shell-trust";
/** 未信任记号。 */
const UNTRUSTED = "untrusted";
/** 信任记号。 */
const TRUSTED = "trusted";

/**
 * 扩展入口：每次会话开始/重建时回报项目信任状态，并注册 `/reload` 驱动命令。
 *
 * 输入: pi — pi 扩展 API（`on("session_start", ...)` / `registerCommand` 在加载期合法）
 * 输出: 无返回值；副作用为一次 `ctx.ui.setStatus` 与一条扩展命令注册。任何异常
 *       都被吞掉——宁可没有信任信号，也不能让报告扩展影响 pi 的会话启动
 * @param {import("@earendil-works/pi-coding-agent").ExtensionAPI} pi
 */
export default function (pi) {
	try {
		pi.on("session_start", async (_event, ctx) => {
			try {
				const trusted = ctx.isProjectTrusted();
				ctx.ui.setStatus(STATUS_KEY, trusted ? TRUSTED : UNTRUSTED);
			} catch (err) {
				console.error(`[pi-shell trust] 回报失败: ${err}`);
			}
		});
	} catch (err) {
		console.error(`[pi-shell trust] 注册失败: ${err}`);
	}
	// change `reload-pi-resources-via-extension`（design D1/D2）：RPC 没有 reload
	// 命令，但扩展命令 ctx 是唯一能触达 `session.reload()` 的旁路。命令名取
	// `reload`（与内置同名 → 补全合并规则自动过滤，菜单零噪音；壳侧 /reload
	// 本地分发在前，只有壳的预检流程会经 `prompt "/reload"` 发到这里）。
	// handler 内的 await 完成后 agent-session 才回 `disposition: "handled"`，
	// 壳侧据此同步判断重载完成。
	try {
		pi.registerCommand("reload", {
			description: "重载 pi 资源（skills/扩展/提示模板）",
			handler: async (_args, ctx) => {
				try {
					// 会话流式/压缩中这里会抛（pi 自带守卫）——吞掉并留痕：
					// handler 抛错也会回 handled，壳侧靠预检+重拉降级判定。
					await ctx.reload();
				} catch (err) {
					console.error(`[pi-shell reload] pi 侧重载失败: ${err}`);
				}
			},
		});
	} catch (err) {
		console.error(`[pi-shell reload] 命令注册失败: ${err}`);
	}
}
