export interface MarkdownSegmentPayload {
  streaming: boolean;
  html?: string;
  chunks?: string[];
  tailHtml?: string;
  hasDefinitions?: boolean;
  renderSettledChunk: (raw: string) => string;
}

interface ChunkRecord {
  raw: string;
  nodes: ChildNode[];
}

interface SegmentState {
  mode: "static" | "streaming";
  chunks: ChunkRecord[];
  staticHtml?: string;
}

const segmentStates = new WeakMap<HTMLElement, SegmentState>();

// Pure-opacity ramp for the newest characters arriving at the end of a stream.
// Avoids filter: blur so WebKit/Wayland stay on the compositor path.
const TAIL_OPACITIES = [0.95, 0.88, 0.78, 0.68, 0.56, 0.44, 0.32, 0.22, 0.14, 0.08];

function htmlToFragment(html: string): DocumentFragment {
  const tpl = document.createElement("template");
  tpl.innerHTML = html;
  return tpl.content;
}

function decorateTailFragment(frag: DocumentFragment): void {
  if (typeof document === "undefined" || document.hidden) return;
  const walker = document.createTreeWalker(frag, NodeFilter.SHOW_TEXT);
  let lastTextNode: Text | null = null;
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (node.textContent && node.textContent.trim().length > 0) {
      lastTextNode = node;
    }
  }
  if (!lastTextNode || !lastTextNode.textContent) return;

  const fullText = lastTextNode.textContent;
  const trimmed = fullText.trimEnd();
  const trailingSpaces = fullText.slice(trimmed.length);
  const chars = Array.from(trimmed);
  const tailCount = Math.min(TAIL_OPACITIES.length, chars.length);
  if (tailCount <= 0) return;

  const activeOpacities = TAIL_OPACITIES.slice(TAIL_OPACITIES.length - tailCount);
  const prefix = chars.slice(0, chars.length - tailCount).join("");
  const tailChars = chars.slice(chars.length - tailCount);

  const parent = lastTextNode.parentNode;
  if (!parent) return;

  const replacement = document.createDocumentFragment();
  if (prefix) {
    replacement.appendChild(document.createTextNode(prefix));
  }
  for (let i = 0; i < tailChars.length; i++) {
    const span = document.createElement("span");
    span.className = "stream-tail-fade";
    span.style.opacity = String(activeOpacities[i]);
    span.textContent = tailChars[i];
    replacement.appendChild(span);
  }
  if (trailingSpaces) {
    replacement.appendChild(document.createTextNode(trailingSpaces));
  }
  parent.replaceChild(replacement, lastTextNode);
}

function removeNodes(nodes: ChildNode[]): void {
  for (const node of nodes) {
    node.parentNode?.removeChild(node);
  }
}

// The previous tail still has fade spans even when its raw text already ends
// at a paragraph boundary. Re-render it once when it becomes settled.
function settledPrefixLength(previous: ChunkRecord[], next: string[]): number {
  const limit = Math.min(previous.length, next.length) - 1;
  let count = 0;
  while (count < limit && previous[count].raw === next[count]) count++;
  return count;
}

export function patchMarkdownSegment(
  el: HTMLElement,
  payload: MarkdownSegmentPayload,
): void {
  let state = segmentStates.get(el);

  if (!payload.streaming) {
    const finalHtml = payload.html ?? "";
    if (
      state?.mode === "streaming" &&
      !payload.hasDefinitions &&
      payload.chunks &&
      payload.chunks.length > 0
    ) {
      const keepCount = settledPrefixLength(state.chunks, payload.chunks);
      if (keepCount > 0) {
        for (const chunk of state.chunks.slice(keepCount)) removeNodes(chunk.nodes);
        for (const raw of payload.chunks.slice(keepCount)) {
          el.appendChild(htmlToFragment(payload.renderSettledChunk(raw)));
        }
        segmentStates.set(el, {
          mode: "static",
          chunks: [],
          staticHtml: finalHtml,
        });
        return;
      }
    }

    if (state?.mode === "static" && state.staticHtml === finalHtml) {
      return;
    }
    el.innerHTML = finalHtml;
    segmentStates.set(el, {
      mode: "static",
      chunks: [],
      staticHtml: finalHtml,
    });
    return;
  }

  if (payload.chunks && payload.chunks.length > 0) {
    if (!state || state.mode !== "streaming") {
      el.textContent = "";
      state = { mode: "streaming", chunks: [] };
      segmentStates.set(el, state);
    }

    const total = payload.chunks.length;
    const prefixLen = total - 1;
    const keepCount = settledPrefixLength(state.chunks, payload.chunks);

    for (let i = keepCount; i < state.chunks.length; i++) {
      removeNodes(state.chunks[i].nodes);
    }
    state.chunks.length = keepCount;

    for (let i = keepCount; i < prefixLen; i++) {
      const raw = payload.chunks[i];
      const frag = htmlToFragment(payload.renderSettledChunk(raw));
      const nodes = Array.from(frag.childNodes);
      el.appendChild(frag);
      state.chunks.push({ raw, nodes });
    }

    const tailRaw = payload.chunks[prefixLen];
    const tailFrag = htmlToFragment(payload.tailHtml ?? "");
    decorateTailFragment(tailFrag);
    const tailNodes = Array.from(tailFrag.childNodes);
    el.appendChild(tailFrag);
    state.chunks.push({ raw: tailRaw, nodes: tailNodes });

    state.mode = "streaming";
    state.staticHtml = undefined;
    return;
  }

  // Fallback path (e.g. markdownPreview where chunk splitting is bypassed).
  const frag = htmlToFragment(payload.html ?? "");
  decorateTailFragment(frag);
  el.replaceChildren(frag);
  segmentStates.set(el, {
    mode: "streaming",
    chunks: [],
    staticHtml: undefined,
  });
}
