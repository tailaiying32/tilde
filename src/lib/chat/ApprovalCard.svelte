<script module lang="ts">
  import type { AgentId } from "../ipc";
  import type { Chat } from "../state/chat.svelte";

  /** Minimal surface ApprovalCard needs from its host chat (satisfied by Chat and the menu bar proxy). */
  export interface ApprovalHost {
    root: string;
    agent: AgentId;
    answer: Chat["answer"];
    chooseWorktree: Chat["chooseWorktree"];
    chooseSite: Chat["chooseSite"];
    chooseNewChats: Chat["chooseNewChats"];
    /** Only a side chat is asked this. */
    chooseSideMove?: Chat["chooseSideMove"];
    openDropped?: Chat["openDropped"];
  }
</script>

<script lang="ts">
  // The one boxed element in the chat, for tool approvals and questions. (A
  // plan is answered in the side panel.) Mouse only: no key approves or
  // denies, so a stray keypress can never approve a command.
  import type { ApprovalItem } from "../state/chat.svelte";
  import { agentLabel } from "../ipc";
  import { diffLines, title } from "../tools";
  import Clipped from "./Clipped.svelte";
  import FileWord from "./FileWord.svelte";
  import Markdown from "./Markdown.svelte";

  // `bare`: shown inside the sidebar's peek card or menu bar dropdown, which draws the frame.
  let {
    item,
    chat,
    bare = false,
    onanswer,
  }: { item: ApprovalItem; chat: ApprovalHost; bare?: boolean; onanswer?: () => void } = $props();

  const call = $derived({ toolId: "", name: item.toolName, input: item.input });
  const diff = $derived(diffLines(call));
  const target = $derived(title(call, chat.root).target);
  /** For the worktree question: the repo's folder name. */
  const repoName = $derived((item.repoRoot ?? "").split(/[\\/]/).filter(Boolean).pop() ?? "this repo");

  type Question = {
    question: string;
    header?: string;
    multiSelect?: boolean;
    options?: { label: string; description?: string }[];
  };
  const questions = $derived.by((): Question[] => {
    const input = item.input;
    if (input && typeof input === "object" && "questions" in input && Array.isArray(input.questions)) {
      return input.questions as Question[];
    }
    return [];
  });

  // What is picked so far, per question: option labels, plus free text.
  let picked = $state<Record<number, string[]>>({});
  let other = $state<Record<number, string>>({});

  function pick(index: number, label: string, multi: boolean) {
    const now = picked[index] ?? [];
    if (multi) {
      picked[index] = now.includes(label) ? now.filter((l) => l !== label) : [...now, label];
    } else {
      picked[index] = [label];
      other[index] = "";
    }
  }

  function typeOther(index: number, text: string, multi: boolean) {
    other[index] = text;
    // For a pick-one question, typing an answer replaces the picked option.
    if (!multi && text.trim()) picked[index] = [];
  }

  /** The answer to one question, the way Claude Code wants it: labels joined by ", ". */
  function answerTo(index: number): string {
    const typed = (other[index] ?? "").trim();
    return [...(picked[index] ?? []), ...(typed ? [typed] : [])].join(", ");
  }

  const complete = $derived(questions.length > 0 && questions.every((_, i) => answerTo(i) !== ""));

  function sendAnswers() {
    const answers = Object.fromEntries(questions.map((q, i) => [q.question, answerTo(i)]));
    void chat.answer(item, "allow", undefined, answers);
    onanswer?.();
  }

  function answer(decision: Parameters<Chat["answer"]>[1], message?: string) {
    void chat.answer(item, decision, message);
    onanswer?.();
  }

  function pickWorktree(choice: Parameters<Chat["chooseWorktree"]>[1]) {
    void chat.chooseWorktree(item, choice);
    onanswer?.();
  }

  function pickSite(decision: Parameters<Chat["chooseSite"]>[1]) {
    void chat.chooseSite(item, decision);
    onanswer?.();
  }

  function pickSideMove(choice: Parameters<Chat["chooseSideMove"]>[1]) {
    void chat.chooseSideMove?.(item, choice);
    onanswer?.();
  }

  function pickNewChats(choice: Parameters<Chat["chooseNewChats"]>[1]) {
    void chat.chooseNewChats(item, choice);
    onanswer?.();
  }

  const outcome = $derived.by(() => {
    if (item.cancelled) return "cancelled";
    if (item.approval === "question") return item.answered === "deny" ? "skipped" : "answered";
    if (item.answered === "allow") return "allowed";
    if (item.answered === "always_allow") return "allowed for this chat";
    if (item.answered === "allow_forever") return "always allowed";
    return "denied";
  });
  const closed = $derived(Boolean(item.answered) || Boolean(item.cancelled));

  /** For the new-chats question: the parts, and which part's brief is open. */
  const parts = $derived(item.parts ?? []);
  let openBrief = $state<number | null>(null);
  const plural = (n: number) => (n === 1 ? "1 chat" : `${n} chats`);
  const startedCount = $derived((item.started ?? []).filter((c) => c.session_id).length);
</script>

{#if item.approval === "new_chats"}
  {#if closed}
    {#if item.cancelled}
      <div class="done">cancelled · new chats</div>
    {:else if item.chatsChoice === "no"}
      <div class="done">declined · new chats</div>
    {:else if item.chatsChoice === "start" && !item.started}
      <div class="done">starting {plural(parts.length)}…</div>
    {:else if item.started}
      <div class="done">started {plural(startedCount)}</div>
      <div class="started">
        {#each item.started as c}
          {#if c.session_id}
            <FileWord word={`[@${c.title}]`} path={`chat:${c.session_id}`} onopen={(p) => chat.openDropped?.(p)} />
          {:else}
            <div class="faint">{c.title} <span class="denied">couldn't start: {c.error}</span></div>
          {/if}
        {/each}
      </div>
    {:else if item.answered === "deny"}
      <!-- The user wrote instead; the agent revises and asks again if wanted. -->
      <div class="done">skipped · new chats</div>
    {/if}
  {:else}
    <div class="approval" class:bare>
      <div class="head"><span class="accent">New chats</span></div>
      {#each parts as part, i}
        {@const open = openBrief === i}
        <div class="part">
          <button class="part-head" aria-expanded={open} onclick={() => (openBrief = open ? null : i)}>
            <span class="bright">{part.title}</span><span class="faint"> · {agentLabel(part.agent ?? chat.agent)}</span>
          </button>
          {#if open}
            <div class="brief"><Markdown text={part.brief} /></div>
          {/if}
        </div>
      {/each}
      <div class="actions">
        <button class="primary" onclick={() => pickNewChats("start")}>Start {plural(parts.length)}</button>
        <button onclick={() => pickNewChats("no")}>Don't start</button>
      </div>
    </div>
  {/if}
{:else if item.approval === "worktree"}
  {#if closed}
    <!-- "New worktree" is followed by the chat's own note naming the branch. -->
    {#if item.cancelled}
      <div class="done">cancelled · worktree question</div>
    {:else if item.choice === "here"}
      <div class="done">working here in {repoName}</div>
    {:else if item.answered === "deny"}
      <!-- The user wrote instead; the agent asks again if it still needs one. -->
      <div class="done">skipped · worktree question</div>
    {/if}
  {:else}
    <!-- The agent asked to do this work in a worktree; its answer comes as its next message. -->
    <div class="approval" class:bare>
      <div class="head">
        <span class="accent">Worktree</span>{#if item.workName}&nbsp;· <span class="bright">{item.workName}</span>{/if}
      </div>
      <div class="actions">
        <button class="primary" onclick={() => pickWorktree("worktree")}>New worktree</button>
        <button onclick={() => pickWorktree("here")}>Work here</button>
      </div>
    </div>
  {/if}
{:else if item.approval === "side_move"}
  {#if closed}
    {#if item.cancelled}
      <div class="done">cancelled · move to sidebar</div>
    {:else}
      <!-- "Not now", or the user wrote instead. Moved, the side chat is gone. -->
      <div class="done">staying a side chat</div>
    {/if}
  {:else}
    <!-- The side chat's agent was asked for work that changes files or runs commands. -->
    <div class="approval" class:bare>
      <div class="head">
        <span class="accent">Needs a full chat</span>{#if item.reason}&nbsp;· <span class="bright">{item.reason}</span>{/if}
      </div>
      <div class="actions">
        <button class="primary" onclick={() => pickSideMove("move")}>Move to sidebar</button>
        <button onclick={() => pickSideMove("stay")}>Not now</button>
      </div>
    </div>
  {/if}
{:else if item.approval === "site"}
  {#if closed}
    {#if item.cancelled}
      <div class="done">cancelled · {item.site}</div>
    {:else if item.answered === "always_allow"}
      <div class="done">added to allowed sites · {item.site}</div>
    {:else if item.answered === "allow"}
      <div class="done">allowed once · {item.site}</div>
    {:else}
      <div class="done"><span class="denied">denied</span> · {item.site}</div>
    {/if}
  {:else}
    <!-- The agent's browser tools reached a site this project doesn't allow; the answer comes as its next message. -->
    <div class="approval" class:bare>
      <div class="head"><span class="accent">Browser</span> · <span class="bright">{item.site}</span></div>
      {#if item.url}<div class="faint command">{item.url}</div>{/if}
      <div class="actions">
        <button class="primary" onclick={() => pickSite("allow")}>Allow once</button>
        <button class="always" onclick={() => pickSite("always_allow")}>Always allow</button>
        <button onclick={() => pickSite("deny")}>Deny</button>
      </div>
    </div>
  {/if}
{:else if closed && item.approval === "tool"}
  <!-- Once answered, a tool approval shrinks to one line; the folded run shows the work. -->
  <div class="done">
    <span class:denied={item.answered === "deny"}>{outcome}</span> · {item.toolName}
    {target.split(/[\\/]/).pop()}
  </div>
{:else}
<div class="approval" class:closed class:bare>
  {#if item.approval === "question"}
    <div class="head"><span class="accent">Question</span></div>
    {#each questions as q, i}
      {@const multi = Boolean(q.multiSelect)}
      <div class="question">
        <div class="bright">{q.question}{#if multi && !closed}<span class="faint detail">· pick any</span>{/if}</div>
        {#if closed}
          {#if item.answers?.[q.question]}
            <div class="dim">→ {item.answers[q.question]}</div>
          {/if}
        {:else}
          {#each q.options ?? [] as option}
            {@const on = (picked[i] ?? []).includes(option.label)}
            <button class="option" class:on onclick={() => pick(i, option.label, multi)}>
              <span class="box">{multi ? (on ? "[x]" : "[ ]") : on ? "(•)" : "( )"}</span>
              <span>
                {option.label}{#if option.description}<span class="faint detail">· {option.description}</span>{/if}
              </span>
            </button>
          {/each}
          <label class="option" class:on={(other[i] ?? "").trim() !== ""}>
            <span class="box">{multi ? ((other[i] ?? "").trim() ? "[x]" : "[ ]") : (other[i] ?? "").trim() ? "(•)" : "( )"}</span>
            <input
              value={other[i] ?? ""}
              oninput={(e) => typeOther(i, e.currentTarget.value, multi)}
              placeholder="something else…"
            />
          </label>
        {/if}
      </div>
    {/each}
  {:else}
    <div class="head"><span class="accent">{item.toolName}</span> · {item.title}</div>
    {#if item.toolName === "Bash"}
      <div class="bright command">$ {target}</div>
    {:else if target}
      <div class="bright command">{target}</div>
    {/if}
    {#if diff && diff.length > 0}
      <Clipped lines={diff} max={16} />
    {/if}
  {/if}

  <div class="actions" class:multi={Boolean(item.alwaysLabel && item.foreverLabel)}>
    {#if closed}
      <span class="faint">{outcome}</span>
    {:else if item.approval === "question"}
      <button class="primary" disabled={!complete} onclick={sendAnswers}>Send answers</button>
      <button onclick={() => answer("deny", "The user skipped these questions. Use your best judgment.")}>
        Skip
      </button>
    {:else}
      <button class="primary" onclick={() => answer("allow")}>Allow</button>
      {#if item.alwaysLabel}
        <button class="always" title={item.alwaysLabel} onclick={() => answer("always_allow")}>{item.alwaysLabel}</button>
      {/if}
      {#if item.foreverLabel}
        <button class="always" title={item.foreverLabel} onclick={() => answer("allow_forever")}>{item.foreverLabel}</button>
      {/if}
      <button onclick={() => answer("deny")}>Deny</button>
    {/if}
  </div>
</div>
{/if}

<style>
  .approval {
    border: 1px solid var(--accent);
    padding: calc(var(--gap) * 0.8) 1.5ch;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.45);
  }
  .approval.bare {
    border: 0;
    padding: 0;
  }
  .approval.closed {
    border-color: var(--line);
  }
  .done {
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .denied {
    color: var(--bad);
  }
  .started {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    margin-left: 1ch;
  }
  .part + .part {
    margin-top: calc(var(--gap) * 0.25);
  }
  .part-head {
    text-align: left;
    cursor: pointer;
  }
  .part-head:hover .bright {
    text-decoration: underline;
    text-underline-offset: 0.2em;
  }
  .brief {
    margin: calc(var(--gap) * 0.35) 0 calc(var(--gap) * 0.2) 1ch;
    padding-left: 1ch;
    border-left: 1px solid var(--line);
  }
  .head {
    color: var(--dim);
  }
  .accent {
    color: var(--accent);
  }
  .bright {
    color: var(--bright);
  }
  .dim {
    color: var(--dim);
  }
  .faint {
    color: var(--faint);
  }
  .detail {
    margin-left: 1ch;
  }
  .command {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .question {
    display: flex;
    flex-direction: column;
  }
  .question + .question {
    margin-top: 0.6em;
  }
  .option {
    display: flex;
    gap: 1ch;
    text-align: left;
    color: var(--fg);
    cursor: pointer;
  }
  .option:hover,
  .option.on {
    color: var(--bright);
  }
  .box {
    flex-shrink: 0;
    white-space: pre;
    color: var(--faint);
  }
  .option.on .box {
    color: var(--accent);
  }
  .option input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: var(--bright);
    caret-color: var(--accent);
  }
  .option input::placeholder {
    color: var(--faint);
  }
  .actions {
    display: flex;
    flex-wrap: nowrap;
    gap: 0.4em 3ch;
    margin-top: 0.4em;
  }
  .actions.multi {
    flex-wrap: wrap;
  }
  .actions button {
    flex-shrink: 0;
    white-space: nowrap;
  }
  .actions button:not(.primary):hover {
    color: var(--bright);
  }
  /* A rule can be long: shrink it to share one line with Allow and Deny. */
  .actions .always {
    flex: 0 1 auto;
    min-width: 0;
    max-width: 44ch;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
