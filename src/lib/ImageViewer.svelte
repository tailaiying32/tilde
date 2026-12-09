<script lang="ts">
  // One of the chat's images, or an image file a link points at, drawn over the top bar, chat and side panel
  // the way settings are, sized to fit. Clicking the picture switches between that and
  // its actual pixels (one image pixel per screen pixel), to make out detail. A pinch,
  // ⌘-scroll or + and - zoom freely, about the pointer; 0 fits it again.
  // ← and → step through the chat's images; Escape, close or a click beside the
  // picture closes it. The picture is read from the core only while shown.
  // A linked file stands alone: ← and → don't step from it. So does a web
  // image from the text (`[image: ...]`), which is fetched only once opened here.
  import { flushSync } from "svelte";
  import BarIcon from "./BarIcon.svelte";
  import { openShownVideo, readImage, readShownImage } from "./ipc";
  import { imageType, SHOWN_VIDEO } from "./paths";
  import type { Chat } from "./state/chat.svelte";

  let { chat }: { chat: Chat } = $props();

  const image = $derived(chat.viewing!);
  /** The linked file shown, if it's one; else one of the chat's images. */
  const file = $derived("path" in image ? image.path : null);
  const list = $derived(file === null ? chat.allImages : []);
  const at = $derived("n" in image ? list.findIndex((i) => i.n === image.n) : -1);
  /** The address of the web image/video shown, if it's one. */
  const web = $derived(file !== null && /^https?:/i.test(file) ? file : null);
  /** Whether the shown file is a video rather than a still image. */
  const isVideo = $derived(file !== null && SHOWN_VIDEO.test(file.replace(/[?#].*$/, "")));
  const name = $derived(
    "n" in image ? `image ${image.n}` : (web ? image.path.replace(/[?#].*$/, "").replace(/\/+$/, "") : image.path).replace(/^.*[\\/]/, ""),
  );

  let url = $state<string | null>(null);
  let failed = $state(false);
  let size = $state<{ w: number; h: number } | null>(null);
  let duration = $state<number | null>(null);
  /** Null when fitted; else the size, where 1 is one image pixel per screen pixel. */
  let zoom = $state<number | null>(null);
  const actual = $derived(!isVideo && zoom !== null);
  /** Fitted, the picture is drawn smaller than its actual pixels. */
  let shrunk = $state(false);

  let root: HTMLElement;
  let stage: HTMLElement;
  let img = $state<HTMLImageElement>();
  let video = $state<HTMLVideoElement>();

  $effect(() => {
    const shown = image;
    const sessionId = chat.sessionId;
    url = null;
    failed = false;
    size = null;
    duration = null;
    zoom = null;
    // A web media link is loaded straight from its address.
    if ("path" in shown && /^https?:/i.test(shown.path)) {
      url = shown.path;
      return;
    }
    let made: string | null = null;
    let gone = false;
    if ("path" in shown && SHOWN_VIDEO.test(shown.path)) {
      openShownVideo(shown.path).then(
        (mediaUrl) => {
          if (gone) return;
          url = mediaUrl;
        },
        (e) => {
          if (gone) return;
          failed = true;
          chat.viewing = null;
          chat.showError(`Couldn't open ${shown.path}: ${e}`);
        },
      );
      return () => {
        gone = true;
      };
    }
    const read = "n" in shown ? readImage(sessionId, shown.n) : readShownImage(shown.path);
    read.then(
      (bytes) => {
        if (gone) return;
        made = URL.createObjectURL(new Blob([bytes], { type: "n" in shown ? shown.media_type : imageType(shown.path) }));
        url = made;
      },
      (e) => {
        if (gone) return;
        failed = true;
        // A linked file that can't be read says why in the chat, like other links.
        if ("path" in shown) {
          chat.viewing = null;
          chat.showError(`Couldn't open ${shown.path}: ${e}`);
        }
      },
    );
    return () => {
      gone = true;
      if (made) URL.revokeObjectURL(made);
    };
  });

  // Take the keys from the message box while open; give them back after.
  $effect(() => {
    root.focus();
    return () => document.querySelector<HTMLTextAreaElement>(".composer textarea")?.focus();
  });

  /** The picture's width at one image pixel per screen pixel. */
  const actualWidth = () => (img ? img.naturalWidth / window.devicePixelRatio : 0);

  function measure() {
    if (!img) return;
    size = { w: img.naturalWidth, h: img.naturalHeight };
    shrunk = !actual && img.clientWidth < actualWidth() - 1;
  }

  /** The fitted picture's size, in the units of `zoom`. */
  function fitZoom() {
    if (!img) return 1;
    const cs = getComputedStyle(stage);
    const w = stage.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    const h = stage.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom);
    return Math.min(w / img.naturalWidth, h / img.naturalHeight, 1) * window.devicePixelRatio;
  }

  const current = () => zoom ?? fitZoom();

  /** Zooms to `next`, keeping the spot at (x, y) in the window where it is.
      Zooming out stops at the fitted size. */
  function zoomTo(next: number, x: number, y: number) {
    if (!img) return;
    const fit = fitZoom();
    next = Math.min(next, Math.max(8, fit * 4));
    const was = img.getBoundingClientRect();
    const fx = (x - was.left) / was.width;
    const fy = (y - was.top) / was.height;
    flushSync(() => (zoom = next <= fit * 1.001 ? null : next));
    const now = img.getBoundingClientRect();
    stage.scrollLeft += now.left + fx * now.width - x;
    stage.scrollTop += now.top + fy * now.height - y;
    measure();
  }

  /** Zooms by a factor about the middle of the view, for the keys. */
  function zoomBy(factor: number) {
    const r = stage.getBoundingClientRect();
    zoomTo(current() * factor, r.left + r.width / 2, r.top + r.height / 2);
  }

  function toggle(e: MouseEvent) {
    if (!img || (!shrunk && !actual)) return;
    if (actual) fit();
    else zoomTo(1, e.clientX, e.clientY);
  }

  function fit() {
    flushSync(() => (zoom = null));
    measure();
  }

  // A trackpad pinch arrives as a wheel with ctrl held (and ⌘-scroll is the
  // mouse's way); plain scrolling pans a zoomed picture.
  function onWheel(e: WheelEvent) {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    zoomTo(current() * Math.exp(-e.deltaY * 0.01), e.clientX, e.clientY);
  }

  // WebKit (the Mac app) reports a pinch as its own gesture events instead.
  $effect(() => {
    let from = 1;
    const start = (e: Event) => {
      e.preventDefault();
      from = current();
    };
    const change = (e: Event) => {
      e.preventDefault();
      const g = e as Event & { scale: number; clientX: number; clientY: number };
      zoomTo(from * g.scale, g.clientX, g.clientY);
    };
    stage.addEventListener("gesturestart", start);
    stage.addEventListener("gesturechange", change);
    return () => {
      stage.removeEventListener("gesturestart", start);
      stage.removeEventListener("gesturechange", change);
    };
  });

  function measureVideo() {
    if (!video) return;
    if (video.videoWidth && video.videoHeight) size = { w: video.videoWidth, h: video.videoHeight };
    if (Number.isFinite(video.duration) && video.duration > 0) duration = video.duration;
  }

  function formatDuration(secs: number): string {
    const total = Math.round(secs);
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    const pad = (n: number) => String(n).padStart(2, "0");
    return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
  }

  /** A media link that didn't load says so in the chat, like a linked file. */
  function onError() {
    if (web) {
      chat.viewing = null;
      chat.showError(`Couldn't load ${web}`);
    } else if (isVideo) {
      failed = true;
    }
  }

  function step(by: number) {
    const next = list[at + by];
    if (next) chat.viewing = next;
  }

  const close = () => (chat.viewing = null);

  // On the window, not the viewer, so the keys work wherever focus went (the
  // app gives it back to the message box when the window comes back to the
  // front). A box still being typed in (the sidebar's rename) keeps them.
  function onKey(e: KeyboardEvent) {
    const el = document.activeElement as HTMLElement | null;
    if (e.defaultPrevented || (el && (el.tagName === "INPUT" || el.isContentEditable))) return;
    if (e.key === "Escape") close();
    else if (isVideo && e.key === " " && video && el !== video) {
      if (video.paused) void video.play();
      else video.pause();
    } else if (!isVideo && e.key === "ArrowLeft") step(-1);
    else if (!isVideo && e.key === "ArrowRight") step(1);
    else if (!isVideo && (e.key === "=" || e.key === "+")) zoomBy(1.25);
    else if (!isVideo && e.key === "-") zoomBy(0.8);
    else if (!isVideo && e.key === "0") fit();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  const meta = $derived(
    [
      failed ? "couldn't load" : size ? `${size.w}×${size.h}` : "",
      isVideo && duration ? formatDuration(duration) : "",
      !isVideo ? (zoom === 1 ? "actual pixels" : zoom ? `${Math.round(zoom * 100)}%` : "") : "",
    ].filter(Boolean),
  );
</script>

<svelte:window onresize={measure} onkeydown={onKey} />

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="viewer" bind:this={root} tabindex="-1" role="dialog" aria-label={name}>
  <!-- It covers the title bar's strip, so its empty space moves the window. -->
  <div class="bar" data-tauri-drag-region>
    <span class="label">
      <span class="name">{name}</span>
      {#each meta as piece}
        <span class="meta">{piece}</span>
      {/each}
    </span>
    {#if list.length > 1}
      <span class="steps">
        <button disabled={at <= 0} title="Previous (←)" onclick={() => step(-1)}>‹</button>
        <span>{at + 1} of {list.length}</span>
        <button disabled={at >= list.length - 1} title="Next (→)" onclick={() => step(1)}>›</button>
      </span>
    {/if}
    <button class="close" title="Close (Esc)" onclick={close}><BarIcon name="close" /></button>
  </div>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="stage" class:actual bind:this={stage} onwheel={isVideo ? undefined : onWheel} onclick={(e) => e.target === stage && close()}>
    {#if url}
      {#if isVideo}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video
          bind:this={video}
          src={url}
          controls
          playsinline
          onloadedmetadata={measureVideo}
          onerror={onError}
        ></video>
      {:else}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
        <img
          bind:this={img}
          src={url}
          alt={name}
          class:zoom-in={shrunk}
          class:zoom-out={actual}
          style:width={zoom ? `${actualWidth() * zoom}px` : null}
          onload={measure}
          onerror={onError}
          onclick={toggle}
        />
      {/if}
    {/if}
  </div>
</div>

<style>
  .viewer {
    position: absolute;
    inset: 0;
    /* Above the side panel's drag edge, like settings. */
    z-index: 2;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    outline: none;
  }
  .bar {
    display: flex;
    gap: 3ch;
    padding: var(--pad-y) var(--pad-x) var(--gap);
    color: var(--dim);
    white-space: nowrap;
  }
  /* Clear of the sidebar toggle, which sits over the top-left corner. */
  :global(.bare) .bar {
    padding-left: calc(var(--toggle-x) + 2em + 2ch + var(--pad-x) * 0.8);
  }
  .label {
    display: flex;
    align-items: baseline;
    gap: 2ch;
    min-width: 0;
  }
  .label .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--fg);
  }
  .label .meta {
    flex-shrink: 0;
    color: var(--faint);
  }
  .steps {
    display: flex;
    gap: 1.5ch;
    color: var(--faint);
  }
  .steps button:disabled {
    color: var(--faint);
    opacity: 0.4;
  }
  .steps button:not(:disabled):hover,
  .close:hover {
    color: var(--fg);
  }
  /* The panel's close icon, so every close in the app looks the same. */
  .close {
    margin-left: auto;
    display: flex;
    align-items: center;
  }
  /* Auto margins centre the picture, yet let a large one scroll from its edge. */
  .stage {
    flex: 1;
    min-height: 0;
    display: flex;
    overflow: hidden;
    padding: 0 var(--pad-x) var(--pad-y);
  }
  .stage.actual {
    overflow: auto;
  }
  img,
  video {
    margin: auto;
    display: block;
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
    border: 1px solid var(--line);
    box-sizing: border-box;
  }
  video {
    background: #000;
  }
  .actual img {
    max-width: none;
    max-height: none;
    height: auto;
    /* Else the row squeezes a picture wider than the view back down. */
    flex-shrink: 0;
  }
  .zoom-in {
    cursor: zoom-in;
  }
  .zoom-out {
    cursor: zoom-out;
  }
</style>
