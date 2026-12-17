---
name: opsx-ext-handoff-change
description: Handoff tasks from an OpenSpec change. Use when the user wants to handoff change to implementing, Also use when the user says "openspec handoff", "opsx handoff".
allowed-tools: Bash(openspec:*)
license: MIT
compatibility: Requires openspec CLI.
metadata:
  author: xxp
  version: "1.0"
---

Handoff tasks from an OpenSpec change.

**Environment chek:** The steps need agent provide the tool `handoff_to_implement`, If the tool is uavailable,report to user and don't do anything else.

**Project check:** These steps expect a project that already uses OpenSpec. Before the first step that writes anything, confirm the project has a root: run `openspec list --json`. Read the JSON even if the command exits non-zero.

If the command exits none-zero, read the json and think how to fix if, and then ,ask user with your suggestions to makesure how to do next.

**Steps**

1. **Select the change**

   If a name is provided, use it. Otherwise:
   - Infer from conversation context if the user mentioned a change
   - If ambiguous, run `openspec list --json` to get available changes and ask the user to select one
   - If there is no available changes report to user.

2. **Check status to understand the schema**
   ```bash
   openspec status --change "<name>" --json
   ```
   Parse the JSON to understand:
   - `schemaName`: The workflow being used (e.g., "spec-driven")
   - `planningHome`, `changeRoot`, and `actionContext`: planning scope and edit constraints
   - Which artifact contains the tasks (typically "tasks" for spec-driven, check status for others)

3. **Process Git Management**
   - If the project managed by Git, Do this step
   - Commit related files of the changes we selected
   - Rememeber the commit hash for create handoff missive

4. **Create Handoff Missive**
   - Use tool `handoff_to_implement` create a opsx change handoff missive
   - The title is 'opsx-change-handoff <name>'
   - Write how to switch the commit include the change in the content if project managed by Git
   - Write how to apply the change in the content

**Output On Completion**

```
## Handoff Complete

**Change:** <change-name>
**Schema:** <schema-name>
**Title:** <massive-title>

```

**Guardrails**
- If any ambiguous, pause and ask
- Pause on errors, blockers, or unclear requirements - don't guess
- Don't write any file, only use tool to create missive