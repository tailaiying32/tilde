<script lang="ts">
  // Chat info's git section: the chat folder's branch and state, and buttons
  // for the usual flow (commit, push, open a pull request, merge it, pull
  // main). The app runs git and gh itself; the user types every message.
  // One button shows the next step; the ▾ joined to it lists them all. Off while the agent
  // works. See PLAN.md, "Git buttons".
  import { onMount } from "svelte";
  import { gitAction, gitState, type GitAction, type GitState } from "../ipc";
  import { shortBranch } from "../paths";
  import type { Chat } from "../state/chat.svelte";

  let { chat, shown = $bindable(false) }: { chat: Chat; shown?: boolean } = $props();

  let git = $state<GitState | null>(null);
  let running = $state<GitAction | null>(null);
  let error = $state("");
  /** An action picked from the ▾ menu; shown instead of the next step while it applies. */
  let picked = $state<GitAction | null>(null);
  let menuOpen = $state(false);
  let menuBox = $state<HTMLElement>();
  let message = $state("");
  let title = $state("");
  let body = $state("");
  let clashSource = $state<"base" | "upstream">("base");

  $effect(() => {
    shown = git !== null;
  });

  $effect(() => {
    if (!git?.merging) clashSource = "base";
  });

  // Another chat: nothing typed or said here carries over. Its last known
  // state shows at once while a fresh one is asked for.
  $effect(() => {
    void chat.sessionId;
    git = chat.gitCache;
    error = message = title = body = "";
    picked = null;
    menuOpen = false;
    clashSource = "base";
  });

  let asked = 0;
  async function refresh(): Promise<void> {
    const mine = ++asked;
    const of = chat;
    try {
      const now = await gitState(of.sessionId);
      of.gitCache = now;
      if (mine === asked && of === chat) git = now;
    } catch {
      of.gitCache = null;
      if (mine === asked && of === chat) git = null;
    }
  }

  // Again when a turn starts or ends, the pull requests change, or the
  // worktree comes or goes. Mid-turn too: only the buttons wait for the agent.
  $effect(() => {
    void chat.prs;
    void chat.workPath;
    void chat.wtStatus;
    void chat.busy;
    void refresh();
  });
  onMount(() => {
    const back = () => void refresh();
    window.addEventListener("focus", back);
    return () => window.removeEventListener("focus", back);
  });

  /** This branch's pull requests (one saved before branches were kept counts for any). */
  const prs = $derived(git?.branch ? chat.prs.filter((pr) => pr.branch === git?.branch || pr.branch === "") : []);
  const latest = (state: string[]) => [...prs].reverse().find((pr) => state.includes(pr.state)) ?? null;
  const openPr = $derived(latest(["open", "draft"]));
  const mergedPr = $derived(openPr ? null : latest(["merged"]));
  const onBase = $derived(!!git?.branch && git.branch === git.base);

  /** Whether each action applies now. */
  const can = $derived.by((): Record<GitAction, boolean> => {
    const g = git;
    if (!g || !g.branch) {
      return { commit: false, sync: false, push: false, open_pr: false, merge: false, abort_merge: false, pull_main: false };
    }
    return {
      commit: g.changed > 0 && !g.merging,
      sync: g.has_remote && !g.merging,
      push: g.has_remote && g.ahead > 0 && !g.merging,
      open_pr:
        g.github && !!g.base && !onBase && !openPr && g.upstream && g.ahead === 0 && g.unmerged > 0 && mergedPr?.head !== g.head,
      merge: g.github && openPr?.state === "open" && g.changed === 0,
      abort_merge: g.merging,
      pull_main: g.has_remote && !!g.base,
    };
  });

  const draftWaits = () => !!git && git.changed === 0 && git.github;

  /** The next step: the first that applies, in the flow's order. */
  const next = $derived.by((): GitAction | null => {
    if (!git || git.merging) return null;
    if (can.commit) return "commit";
    if (can.sync && (git.ahead > 0 || git.behind_upstream > 0)) return "sync";
    if (can.open_pr) return "open_pr";
    // A draft shows merge greyed out: ready it on GitHub first.
    if (can.merge || (openPr?.state === "draft" && draftWaits())) return "merge";
    if (can.pull_main && (mergedPr || (onBase && git.behind > 0))) return "pull_main";
    return null;
  });
  const action = $derived(picked && can[picked] ? picked : next);
  const clashTarget = $derived(clashSource === "upstream" ? `origin/${git?.branch ?? "branch"}` : (git?.base ?? "main"));

  const LABEL: Record<GitAction, string> = {
    commit: "commit",
    sync: "sync",
    push: "push",
    open_pr: "open PR",
    merge: "merge",
    abort_merge: "cancel merge",
    pull_main: "pull main",
  };
  const MENU: GitAction[] = ["commit", "sync", "push", "open_pr", "merge", "pull_main"];
  function label(a: GitAction): string {
    if (a === "sync" && git) {
      const parts: string[] = [];
      if (git.behind_upstream > 0) parts.push(`↓${git.behind_upstream}`);
      if (git.ahead > 0) parts.push(`↑${git.ahead}`);
      return parts.length ? `sync ${parts.join(" ")}` : "sync";
    }
    if (a === "pull_main" && git?.base) return `pull ${git.base}`;
    if (a === "merge" && openPr?.state === "draft") return "merge (draft)";
    return LABEL[a];
  }

  // A PR title starts as the last commit's first line.
  $effect(() => {
    if (action === "open_pr" && !title && git) title = git.last_subject;
  });

  const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
  const off = $derived(chat.busy || running !== null);
  const ready = $derived(
    action === "commit" ? message.trim() !== "" : action === "open_pr" ? title.trim() !== "" : action !== null,
  );

  async function run(what: GitAction | null = action): Promise<void> {
    if (!what || off) return;
    error = "";
    running = what;
    try {
      const text = what === "commit" ? message : what === "open_pr" ? title : undefined;
      const outcome = await gitAction(chat.sessionId, what, text, what === "open_pr" ? body : undefined);
      if (outcome.kind === "done") {
        git = outcome.state;
        chat.gitCache = outcome.state;
        if (what === "commit") message = "";
        if (what === "open_pr") title = body = "";
        picked = null;
        clashSource = "base";
        chat.bumpDiff();
      } else {
        clashSource = what === "sync" ? "upstream" : "base";
        await refresh();
      }
    } catch (e) {
      error = String(e);
    } finally {
      running = null;
    }
  }

  function askAgent(): void {
    if (!git) return;
    const files = git.clashes.join(", ");
    void chat.send(
      `Merging ${clashTarget} into this branch clashed in: ${files}. Resolve the clashes, commit the merge, and push.`,
      [],
    );
  }

  async function cancelMerge(): Promise<void> {
    const files = git?.clashes.join(", ") ?? "";
    await run("abort_merge");
    if (!error) error = `merge cancelled: clashes in ${files}`;
  }

  function pick(a: GitAction): void {
    picked = a;
    menuOpen = false;
    error = "";
  }

  function keys(e: KeyboardEvent, multiline = false): void {
    if (e.key === "Enter" && (!multiline || e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      if (ready) void run();
    } else if (e.key === "Escape") {
      (e.currentTarget as HTMLInputElement).blur();
    }
  }

  // A click outside the open menu, or Escape, closes it.
  $effect(() => {
    if (!menuOpen || !menuBox) return;
    const box = menuBox;
    const away = (e: PointerEvent) => {
      if (!box.contains(e.target as Node)) menuOpen = false;
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") menuOpen = false;
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape);
    };
  });
</script>

{#if git}
  {@const pr = openPr ?? mergedPr}
  <section class="git">
    <div class="pair head">
      <span>git</span>
      <span>{git.branch ? shortBranch(git.branch) : "detached"}</span>
    </div>
    <!-- One line each, marked in a column like tasks and subagents. -->
    {#if git.changed || git.ahead || git.behind_upstream || ((!onBase || !git.upstream) && git.behind && git.base) || pr}
      <div>
        {#if git.changed}
          <div class="line">
            <span class="mark changed">●</span>
            <button class="diff-link" onclick={() => chat.openChanges({ scope: "uncommitted" })}>
              {plural(git.changed, "changed file")}
            </button>
          </div>
        {/if}
        {#if git.ahead}
          <div class="line"><span class="mark">↑</span><span>{plural(git.ahead, "commit")} not pushed</span></div>
        {/if}
        {#if git.behind_upstream}
          <div class="line"><span class="mark">↓</span><span>{plural(git.behind_upstream, "commit")} to pull</span></div>
        {/if}
        {#if (!onBase || !git.upstream) && git.behind && git.base}
          <div class="line"><span class="mark">↓</span><span>{git.behind} behind {git.base}</span></div>
        {/if}
        {#if pr}
          <div class="line">
            <span class="mark pr {pr.state}">●</span>
            <span class="pair grow"><span>PR #{pr.number}</span><span class="pr {pr.state}">{pr.state}</span></span>
          </div>
        {/if}
      </div>
    {/if}

    {#if git.merging && git.clashes.length && !chat.busy}
      <!-- Laid out like the chat's approval cards. -->
      <div class="card" role="alertdialog">
        <div class="dim"><span class="accent">clash</span> · merging {clashTarget} into this branch</div>
        <div>
          {#each git.clashes as file (file)}
            <div class="line"><span class="mark bad">!</span><span class="bright">{file}</span></div>
          {/each}
        </div>
        <div class="actions">
          <button class="primary" disabled={off} onclick={askAgent}>ask the agent</button>
          <button disabled={off} onclick={cancelMerge}>cancel</button>
        </div>
      </div>
    {:else if git.branch}
      <!-- Typed text sits behind the message box's ">" marker. -->
      {#if action === "commit"}
        <label class="line prompt">
          <span class="mark accent">&gt;</span>
          <input placeholder="commit message" bind:value={message} disabled={off} onkeydown={(e) => keys(e)} />
        </label>
      {:else if action === "open_pr"}
        <div>
          <label class="line prompt">
            <span class="mark accent">&gt;</span>
            <input placeholder="PR title" bind:value={title} disabled={off} onkeydown={(e) => keys(e)} />
          </label>
          <label class="line prompt body">
            <span class="mark"></span>
            <textarea placeholder="PR body" rows="3" bind:value={body} disabled={off} onkeydown={(e) => keys(e, true)}></textarea>
          </label>
        </div>
      {/if}
      <div class="actions picker" bind:this={menuBox}>
        {#if action}
          {@const blocked = off || !ready || !can[action]}
          <!-- The next step with its ▾ joined on, so the list opens under both. -->
          <span class="split">
            <button class="primary" disabled={blocked} onclick={() => run()}>
              {running ? "…" : label(action)}
            </button>
            <button
              class="primary arrow"
              class:quiet={blocked}
              aria-label="all git steps"
              aria-haspopup="menu"
              aria-expanded={menuOpen}
              disabled={off}
              onclick={() => (menuOpen = !menuOpen)}>▾</button
            >
          </span>
        {:else}
          <button
            class:open={menuOpen}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            disabled={off}
            onclick={() => (menuOpen = !menuOpen)}>more ▾</button
          >
        {/if}
        {#if menuOpen}
          <div class="menu" role="menu">
            {#each MENU as a (a)}
              <button role="menuitem" class:on={a === action} disabled={!can[a]} onclick={() => pick(a)}>{label(a)}</button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
    {#if error}
      <div class="line"><span class="mark bad">!</span><span class="bad message">{error}</span></div>
    {/if}
  </section>
{/if}

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.6);
  }
  .head {
    color: var(--faint);
  }
  /* Text on the left, a state on the right (as in InfoView). */
  .pair {
    display: flex;
    gap: 2ch;
    min-width: 0;
  }
  .pair > :first-child {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pair > :last-child {
    margin-left: auto;
    flex-shrink: 0;
  }
  .grow {
    flex: 1;
  }
  .line {
    display: flex;
    min-width: 0;
  }
  .mark {
    width: 2.5ch;
    flex-shrink: 0;
    color: var(--faint);
  }
  .mark.changed {
    color: var(--yellow);
  }
  .pr.open {
    color: var(--ok);
  }
  .pr.draft {
    color: var(--dim);
  }
  .pr.merged {
    color: var(--purple);
  }
  .pr.closed {
    color: var(--bad);
  }
  .accent {
    color: var(--accent);
  }
  .dim {
    color: var(--dim);
  }
  .bright {
    color: var(--bright);
  }
  .bad {
    color: var(--bad);
  }
  .message {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  /* The message box's look: bare text after the marker. */
  .prompt {
    cursor: text;
  }
  .prompt input,
  .prompt textarea {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: var(--bright);
    caret-color: var(--accent);
    font: inherit;
    line-height: inherit;
    resize: none;
  }
  /* A PR's body reads under its title, a step quieter. */
  .prompt.body {
    margin-top: calc(var(--gap) * 0.4);
  }
  .prompt.body textarea {
    color: var(--fg);
  }
  .prompt input::placeholder,
  .prompt textarea::placeholder {
    color: var(--faint);
  }
  /* Buttons as in an approval card: the next step strong, the rest as text. */
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 3ch;
    margin-top: calc(var(--gap) * 0.4);
  }
  .actions > button:not(.primary) {
    color: var(--dim);
  }
  .actions > button:not(.primary):hover:not(:disabled),
  .actions > button.open {
    color: var(--bright);
  }
  .picker {
    position: relative;
  }
  .split {
    display: inline-flex;
  }
  /* A thin cut in the block marks where the ▾ starts. */
  .arrow {
    border-left: 1px solid var(--bg);
  }
  /* With the step greyed out, the ▾ looks the same but still opens. */
  .arrow.quiet:not(:disabled) {
    background: var(--line);
    color: var(--faint);
  }
  .arrow.quiet:not(:disabled):hover {
    color: var(--fg);
  }
  .menu {
    position: absolute;
    top: calc(100% + var(--gap) * 0.4);
    left: 0;
    z-index: 10;
    display: flex;
    flex-direction: column;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: nowrap;
  }
  .menu button {
    text-align: left;
    padding: 0 2ch;
    color: var(--dim);
  }
  .menu button:hover:not(:disabled) {
    color: var(--fg);
  }
  .menu button.on {
    color: var(--accent);
  }
  .menu button:disabled {
    opacity: 0.4;
  }
  .diff-link {
    text-align: left;
    color: inherit;
  }
  .diff-link:hover {
    color: var(--bright);
  }
  .card {
    margin-top: calc(var(--gap) * 0.4);
    border: 1px solid var(--accent);
    padding: calc(var(--gap) * 0.8) 1.5ch;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.45);
  }
</style>
