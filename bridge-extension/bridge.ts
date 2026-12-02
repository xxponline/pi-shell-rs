// 工具桥的 pi 侧固定管子（`Docs/tool-bridge-protocol.md`、design D3/D4）。
//
// 这里**不含任何具体工具知识**：工具名、描述、参数 schema 全部在加载时从宿主
// 取回（manifest），执行时把调用原样转上桥。工具集按启动可变，本文件不随之改动。
//
// 加载方式（宿主自动完成）：`pi --mode rpc -e <临时文件> ...`，环境变量只有
//   PI_SHELL_TOOL_BRIDGE_ADDR   桥监听地址（127.0.0.1:<port>）
//   PI_SHELL_TOOL_BRIDGE_TOKEN  本次会话的一次性共享 token
//
// 失败语义（design D7）：加载期连不上桥 → 记一条 console.error 后静默返回，
// pi 启动照常完成、注入工具缺席（宿主侧另有握手超时告警）。运行期断链 →
// 在途调用返回 isError 结果，后续调用快速失败，不让 pi 崩溃或挂死。

import net from "node:net";

const ADDR_ENV = "PI_SHELL_TOOL_BRIDGE_ADDR";
const TOKEN_ENV = "PI_SHELL_TOOL_BRIDGE_TOKEN";
/** 连接 + 握手总超时（小于宿主 5s 握手告警，保证降级先由本端确定）。 */
const CONNECT_TIMEOUT_MS = 3000;

/**
 * 扩展入口：连接桥 → 取清单 → 逐条注册工具。
 *
 * 输入: pi — pi 扩展 API（`registerTool` 在加载期合法）
 * 输出: Promise<void>；任何失败都只打印一条警告并返回，不抛给 pi 的加载流程
 * @param {import("@earendil-works/pi-coding-agent").ExtensionAPI} pi
 */
export default async function (pi) {
	const addr = process.env[ADDR_ENV];
	const token = process.env[TOKEN_ENV];
	if (!addr || !token) {
		// 未配置桥（如手动 `-e` 本文件调试）：无声退出，不打扰正常启动。
		return;
	}

	let conn;
	try {
		conn = await connectBridge(addr, token, CONNECT_TIMEOUT_MS);
		const manifest = await conn.request({ method: "manifest" });
		if (!manifest || manifest.ok !== true) {
			throw new Error(`清单请求失败: ${manifest && manifest.error ? manifest.error : "无应答"}`);
		}
		const tools = Array.isArray(manifest.manifest) ? manifest.manifest : [];
		for (const spec of tools) registerTool(pi, conn, spec);
	} catch (err) {
		console.error(`[pi-shell tool-bridge] 桥不可用，注入工具缺席: ${err}`);
		if (conn) conn.close();
	}
}

/**
 * 把一条宿主清单注册为 pi 工具，execute 转发到桥。
 *
 * 输入: pi — 扩展 API；conn — 已握手的桥连接；
 *       spec — 宿主清单项（name/description/parameters/promptSnippet/promptGuidelines）
 * 输出: 无返回值；副作用为 `pi.registerTool`。字段不全的条目跳过（宿主已校验过，
 *       这里只做防御，避免单条脏数据拖垮整次加载）
 */
function registerTool(pi, conn, spec) {
	if (!spec || typeof spec.name !== "string" || spec.name.length === 0) return;
	pi.registerTool({
		name: spec.name,
		label: spec.label ?? spec.name,
		description: spec.description ?? "",
		parameters: spec.parameters ?? { type: "object", properties: {} },
		promptSnippet: spec.promptSnippet,
		promptGuidelines: spec.promptGuidelines,
		async execute(toolCallId, params) {
			try {
				const reply = await conn.request({
					method: "call",
					callId: toolCallId,
					name: spec.name,
					arguments: params ?? {},
				});
				if (!reply || reply.ok !== true) {
					const reason = reply && reply.error ? reply.error : "宿主未应答";
					return failure(`工具调用失败: ${reason}`);
				}
				const result = reply.result ?? {};
				return {
					content: [{ type: "text", text: String(result.text ?? "") }],
					isError: result.isError === true,
					// 工具批后提前收束（add-session-wait Q1）：仅在宿主显式要求时
					// 透传，pi 侧整批全为 true 才停——不改变其它工具的续跑行为。
					...(result.terminate === true ? { terminate: true } : {}),
				};
			} catch (err) {
				// 断链或超时：作为工具失败返回，模型可继续，pi 不崩。
				return failure(`工具桥不可用: ${err}`);
			}
		},
	});
}

/**
 * 构造 pi 的失败工具结果。
 *
 * 输入: text — 错误文案（进模型可见内容）
 * 输出: `{content:[{type:"text",text}], isError:true}`；会话继续，不中断
 */
function failure(text) {
	return { content: [{ type: "text", text }], isError: true };
}

/**
 * 解析 `host:port`（宿主恒发 `127.0.0.1:<port>`）。
 *
 * 输入: addr — 环境变量里的地址；输出: `{host, port}`；格式异常抛错
 */
function parseAddr(addr) {
	const idx = addr.lastIndexOf(":");
	if (idx <= 0) throw new Error(`桥地址格式非法: ${addr}`);
	const host = addr.slice(0, idx);
	const port = Number(addr.slice(idx + 1));
	if (!Number.isInteger(port) || port <= 0) throw new Error(`桥端口非法: ${addr}`);
	return { host, port };
}

/**
 * 建立桥连接并完成 token 鉴权。
 *
 * 输入: addr — 监听地址；token — 共享 token；timeoutMs — 连接+握手总超时
 * 输出: Promise<{request, close}>——`request(frame)` 发一帧请求并等应答；
 *       `close()` 主动断开。连接错误/超时/鉴权失败均 reject
 */
function connectBridge(addr, token, timeoutMs) {
	return new Promise((resolve, reject) => {
		const socket = net.createConnection(parseAddr(addr));
		socket.setEncoding("utf8");

		/** 未完成请求：id → {resolve, reject}（v1 一帧一应答，宿主从不主动发消息）。 */
		const pending = new Map();
		let nextId = 1;
		let buffer = "";
		let settled = false;
		let dead = false;

		const timer = setTimeout(() => fail(new Error(`连接/握手超时 ${timeoutMs}ms`)), timeoutMs);

		/** 断链收尾：拒绝全部未完成请求、销毁 socket，只生效一次。 */
		function fail(err) {
			if (dead) return;
			dead = true;
			clearTimeout(timer);
			for (const waiter of pending.values()) waiter.reject(err);
			pending.clear();
			if (!settled) {
				settled = true;
				reject(err);
			}
			try {
				socket.destroy();
			} catch {
				// 已关闭：忽略。
			}
		}

		const api = {
			request(frame) {
				if (dead) return Promise.reject(new Error("桥连接已断开"));
				const id = String(nextId++);
				return new Promise((res, rej) => {
					pending.set(id, { resolve: res, reject: rej });
					try {
						socket.write(`${JSON.stringify({ ...frame, id })}\n`);
					} catch (err) {
						pending.delete(id);
						rej(err);
					}
				});
			},
			close() {
				dead = true;
				clearTimeout(timer);
				for (const waiter of pending.values()) waiter.reject(new Error("桥连接已关闭"));
				pending.clear();
				try {
					socket.destroy();
				} catch {
					// 已关闭：忽略。
				}
			},
		};

		socket.on("connect", () => {
			socket.write(`${JSON.stringify({ method: "hello", token })}\n`);
		});

		socket.on("data", (chunk) => {
			buffer += chunk;
			let idx;
			while ((idx = buffer.indexOf("\n")) >= 0) {
				const line = buffer.slice(0, idx).trim();
				buffer = buffer.slice(idx + 1);
				if (line.length === 0) continue;
				let frame;
				try {
					frame = JSON.parse(line);
				} catch {
					continue; // 脏行不作为致命错误（与宿主侧 ParseError 同策略）。
				}
				if (frame.hello === true) {
					if (!settled) {
						settled = true;
						clearTimeout(timer);
						resolve(api);
					}
					continue;
				}
				const waiter = frame.id === undefined ? undefined : pending.get(String(frame.id));
				if (!waiter) continue;
				pending.delete(String(frame.id));
				waiter.resolve(frame);
			}
		});

		socket.on("error", (err) => fail(err));
		socket.on("close", () => fail(new Error("桥连接已关闭")));
	});
}
