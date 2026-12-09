<script lang="ts">
  // The changed files as a folder tree, on the left when the Changes view is
  // full screen, with the totals fixed above it. Folders with one child fold
  // into one line.
  import type { DiffFile } from "../ipc";
  import { diffView } from "./viewPrefs.svelte";

  let {
    files,
    activeFile,
    commentCounts,
    added,
    removed,
    onselect,
  }: {
    files: DiffFile[];
    activeFile: string | null;
    commentCounts: Map<string, number>;
    added: number;
    removed: number;
    onselect: (path: string) => void;
  } = $props();

  type TreeNode =
    | { kind: "dir"; name: string; fullPath: string; children: TreeNode[] }
    | { kind: "file"; name: string; file: DiffFile };

  function buildTree(list: DiffFile[]): TreeNode[] {
    type RawDir = { dirs: Map<string, RawDir>; files: DiffFile[] };
    const root: RawDir = { dirs: new Map(), files: [] };

    for (const file of list) {
      const parts = file.path.split("/");
      let cur = root;
      for (let i = 0; i < parts.length - 1; i++) {
        let next = cur.dirs.get(parts[i]);
        if (!next) {
          next = { dirs: new Map(), files: [] };
          cur.dirs.set(parts[i], next);
        }
        cur = next;
      }
      cur.files.push(file);
    }

    function convert(dir: RawDir, prefix: string): TreeNode[] {
      const out: TreeNode[] = [];
      const dirNames = [...dir.dirs.keys()].sort((a, b) => a.localeCompare(b));
      for (const name of dirNames) {
        let label = name;
        let sub = dir.dirs.get(name)!;
        let fullPath = prefix ? `${prefix}/${name}` : name;
        // Collapse single-child folder chains (e.g. src/lib/diff).
        while (sub.files.length === 0 && sub.dirs.size === 1) {
          const [childName, childDir] = [...sub.dirs.entries()][0];
          label = `${label}/${childName}`;
          fullPath = `${fullPath}/${childName}`;
          sub = childDir;
        }
        out.push({ kind: "dir", name: label, fullPath, children: convert(sub, fullPath) });
      }
      const sortedFiles = [...dir.files].sort((a, b) => a.path.localeCompare(b.path));
      for (const file of sortedFiles) {
        const name = file.path.split("/").pop() || file.path;
        out.push({ kind: "file", name, file });
      }
      return out;
    }

    return convert(root, "");
  }

  const tree = $derived(buildTree(files));

  // Its right edge drags to set its width, which the app remembers.
  // Double-click the edge: back to the usual width.
  let nav = $state<HTMLElement>();
  let startX = 0;
  let startWidth = 0;
  function drag(e: PointerEvent) {
    diffView.setTreeWidth(startWidth + e.clientX - startX, false);
  }
  function endDrag() {
    document.documentElement.classList.remove("resizing");
    window.removeEventListener("pointermove", drag);
    window.removeEventListener("pointerup", endDrag);
    window.removeEventListener("pointercancel", endDrag);
    diffView.setTreeWidth(diffView.treeWidth, true);
  }
  function startDrag(e: PointerEvent) {
    if (!nav) return;
    e.preventDefault();
    startX = e.clientX;
    startWidth = nav.getBoundingClientRect().width;
    // Keeps the resize cursor while the pointer is off the edge.
    document.documentElement.classList.add("resizing");
    window.addEventListener("pointermove", drag);
    window.addEventListener("pointerup", endDrag);
    window.addEventListener("pointercancel", endDrag);
  }

  function badge(status: DiffFile["status"]): string {
    if (status === "added") return "A";
    if (status === "deleted") return "D";
    if (status === "renamed") return "R";
    return "M";
  }
</script>

{#snippet renderNodes(nodes: TreeNode[], depth: number)}
  {#each nodes as node (node.kind === "dir" ? `d:${node.fullPath}` : `f:${node.file.path}`)}
    {#if node.kind === "dir"}
      <div class="dir" style:padding-left="calc(var(--tree-left) + {depth * 1.4}ch)">{node.name}/</div>
      {@render renderNodes(node.children, depth + 1)}
    {:else}
      {@const count = commentCounts.get(node.file.path) ?? 0}
      <button
        class="file"
        class:on={activeFile === node.file.path}
        style:padding-left="calc(var(--tree-left) + {depth * 1.4}ch)"
        title={node.file.path}
        onclick={() => onselect(node.file.path)}
      >
        <span class="badge {node.file.status}">{badge(node.file.status)}</span>
        <span class="name">{node.name}</span>
        {#if count > 0}
          <span class="dot" title="{count} {count === 1 ? 'comment' : 'comments'}">●</span>
        {/if}
        <span class="stats">
          {#if node.file.added}<span class="add">+{node.file.added}</span>{/if}
          {#if node.file.removed}<span class="del">−{node.file.removed}</span>{/if}
        </span>
      </button>
    {/if}
  {/each}
{/snippet}

<nav
  class="tree"
  aria-label="Changed files"
  bind:this={nav}
  style:width={diffView.treeWidth === null ? undefined : `${diffView.treeWidth}px`}
  style:max-width={diffView.treeWidth === null ? undefined : "60%"}
>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="grip" onpointerdown={startDrag} ondblclick={() => diffView.setTreeWidth(null, true)}></div>
  <div class="totals">
    <span>{files.length} {files.length === 1 ? "file" : "files"}</span>
    <span class="stats">
      {#if added}<span class="add">+{added}</span>{/if}
      {#if removed}<span class="del">−{removed}</span>{/if}
    </span>
  </div>
  <div class="list">
    {@render renderNodes(tree, 0)}
  </div>
</nav>

<style>
  .tree {
    /* The same room on both sides, and the same as the code pane beside it
       (its --pane-x in full screen). */
    --tree-left: calc(var(--pad-x) * 0.8);
    --tree-right: calc(var(--pad-x) * 0.8);
    width: 32ch;
    min-width: 24ch;
    max-width: 44ch;
    flex-shrink: 0;
    border-right: 1px solid var(--line);
    position: relative;
    display: flex;
    flex-direction: column;
    user-select: none;
    -webkit-user-select: none;
  }
  .grip {
    position: absolute;
    top: 0;
    bottom: 0;
    right: -4px;
    width: 8px;
    cursor: col-resize;
    z-index: 4;
  }
  .grip:hover,
  .grip:active {
    background: linear-gradient(to right, transparent 3px, var(--faint) 3px, var(--faint) 5px, transparent 5px);
  }
  .totals {
    flex-shrink: 0;
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 1ch;
    padding: calc(var(--gap) * 0.5) var(--tree-right) calc(var(--gap) * 0.5) var(--tree-left);
    border-bottom: 1px solid var(--line);
    color: var(--fg);
    white-space: nowrap;
  }
  .totals .stats {
    color: inherit;
  }
  /* Room for the 10px scroll bar is always kept, and taken out of the rows'
     right padding, so a short list and a long one line up with the totals. */
  .list {
    --list-right: calc(var(--tree-right) - 10px);
    flex: 1;
    min-height: 0;
    overflow-y: scroll;
    padding: calc(var(--gap) * 0.8) 0;
  }
  .dir {
    color: var(--faint);
    padding-right: var(--list-right);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    margin-top: calc(var(--gap) * 0.35);
  }
  .dir:first-child {
    margin-top: 0;
  }
  .file {
    width: 100%;
    box-sizing: border-box;
    display: flex;
    align-items: baseline;
    gap: 0.8ch;
    padding-right: var(--list-right);
    text-align: left;
    color: var(--dim);
  }
  .file:hover {
    color: var(--fg);
    background: color-mix(in srgb, var(--panel) 60%, transparent);
  }
  .file.on {
    color: var(--bright);
    background: var(--panel);
  }
  .badge {
    width: 1.2ch;
    flex-shrink: 0;
    color: var(--dim);
  }
  .badge.added {
    color: var(--ok);
  }
  .badge.deleted {
    color: var(--bad);
  }
  .badge.renamed {
    color: var(--blue);
  }
  .badge.modified {
    color: var(--accent);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dot {
    color: var(--accent);
    flex-shrink: 0;
  }
  .stats {
    display: flex;
    gap: 0.6ch;
    flex-shrink: 0;
  }
  .add {
    color: var(--ok);
  }
  .del {
    color: var(--bad);
  }
</style>
