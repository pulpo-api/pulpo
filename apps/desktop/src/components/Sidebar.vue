<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import TreeView from "./TreeView.vue";
import type { Flow, RequestEntry, TreeNode, Workspace } from "../workspace";
import { dragging, dropHint, parentOf, startRenaming, type DropPosition } from "../treeState";

const props = defineProps<{
  workspace: Workspace | null;
  /** Every open collection (B9.13), the active one marked. */
  collections?: { root: string; name: string; tree: TreeNode[]; active: boolean }[];
  /** The collection whose ✕ waits for a second press (unsaved changes). */
  closingRoot?: string | null;
  selectedId: string;
  folderId: string;
  dirty: Set<string>;
  persistent: boolean;
  /** The live bridge for the user's AI is on. */
  aiLive?: boolean;
  /** Flows of the workspace, and the one open in the main area. */
  flows: Flow[];
  openFlowId: string | null;
  /** Folders whose contract changed. */
  driftCount: number;
}>();
const newFlowName = ref<string | null>(null);
function startFlow() {
  newFlowName.value = "";
}
function confirmFlow() {
  const name = newFlowName.value?.trim();
  newFlowName.value = null;
  if (name) emit("newFlow", name);
}

const emit = defineEmits<{
  select: [entry: RequestEntry];
  selectIn: [root: string, entry: RequestEntry];
  activate: [root: string];
  closeCollection: [root: string];
  folder: [id: string];
  open: [];
  newRequest: [name: string];
  newFolder: [name: string];
  import: [];
  rename: [id: string, name: string];
  duplicate: [id: string];
  delete: [node: TreeNode];
  move: [id: string, target: string, index: number];
  editFolder: [id: string];
  copyCurl: [id: string];
  copyLink: [id: string];
  link: [text: string];
  addExample: [id: string];
  runFolder: [id: string];
  export: [id: string];
  git: [];
  contracts: [];
  mock: [];
  ai: [];
  history: [];
  capture: [];
  plugins: [];
  chat: [];
  openFlow: [id: string];
  newFlow: [name: string];
  flowFromHar: [];
  askFlow: [];
  addToFlow: [requestId: string];
  chainFolder: [folderId: string];
}>();

const query = ref("");

// ---- the open collections (B9.13): each a block that folds; the others start folded
const folded = ref(new Set<string>());
const openedOthers = ref(new Set<string>());
function isOpen(c: { root: string; active: boolean }) {
  return c.active ? !folded.value.has(c.root) : openedOthers.value.has(c.root);
}
function flipCollection(c: { root: string; active: boolean }) {
  const set = c.active ? folded.value : openedOthers.value;
  const next = new Set(set);
  if (next.has(c.root)) next.delete(c.root);
  else next.add(c.root);
  if (c.active) folded.value = next;
  else openedOthers.value = next;
}
const blocks = computed(() =>
  props.collections?.length ? props.collections : props.workspace ? [{ root: props.workspace.root, name: props.workspace.name, tree: props.workspace.tree, active: true }] : [],
);
const treeNav = ref<HTMLElement | null>(null);

/** Share of the height for the flows (the requests get the rest); dragged on the line between them, remembered. */
const FLOWS_SHARE_KEY = "pulpo.flowsShare";
const flowsShare = ref(readShare());
function readShare(): number {
  try {
    const value = Number(localStorage.getItem(FLOWS_SHARE_KEY));
    return value >= 15 && value <= 85 ? value : 40;
  } catch {
    return 40;
  }
}
const flowsSection = ref<HTMLElement | null>(null);
function startSplit(down: MouseEvent) {
  const top = treeNav.value?.getBoundingClientRect().top;
  const bottom = flowsSection.value?.getBoundingClientRect().bottom;
  if (top === undefined || bottom === undefined || bottom <= top) return;
  down.preventDefault();
  const move = (e: MouseEvent) => {
    const share = ((bottom - e.clientY) / (bottom - top)) * 100;
    flowsShare.value = Math.round(Math.min(85, Math.max(15, share)));
  };
  const up = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    document.body.style.cursor = "";
    try {
      localStorage.setItem(FLOWS_SHARE_KEY, String(flowsShare.value));
    } catch {
      /* not remembered; nothing else breaks */
    }
  };
  document.body.style.cursor = "row-resize";
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}
function resetSplit() {
  flowsShare.value = 40;
  try {
    localStorage.removeItem(FLOWS_SHARE_KEY);
  } catch {
    /* ignore */
  }
}
watch(
  () => props.selectedId,
  () =>
    void nextTick(() =>
      treeNav.value?.querySelector(".row.item.active")?.scrollIntoView({ block: "nearest" }),
    ),
);
const searchBox = ref<HTMLInputElement | null>(null);
defineExpose({
  focusSearch: () => {
    searchBox.value?.focus();
    searchBox.value?.select();
  },
});

/** Keeps requests whose name, URL or method match every word, and the folders that lead to them. */
function filter(nodes: TreeNode[], words: string[]): TreeNode[] {
  const out: TreeNode[] = [];
  for (const node of nodes) {
    if (node.type === "folder") {
      const nameMatches = words.every((w) => node.name.toLowerCase().includes(w));
      const children = nameMatches ? node.children : filter(node.children, words);
      if (children.length) out.push({ ...node, children });
    } else {
      const haystack = `${node.name} ${node.request.url} ${node.request.method} ${node.protocol}`.toLowerCase();
      if (words.every((w) => haystack.includes(w))) out.push(node);
    }
  }
  return out;
}

const words = computed(() => query.value.toLowerCase().split(/\s+/).filter(Boolean));
/** Above this many requests the tree starts with its folders closed. */
const BIG_COLLECTION = 200;
const requestCount = computed(() => {
  let count = 0;
  const walk = (nodes: TreeNode[]) => nodes.forEach((n) => (n.type === "folder" ? walk(n.children) : count++));
  walk(props.workspace?.tree ?? []);
  return count;
});
const visibleTree = computed(() => {
  const tree = props.workspace?.tree ?? [];
  return words.value.length ? filter(tree, words.value) : tree;
});

const creating = ref<"request" | "folder" | null>(null);
const draft = ref("");
const input = ref<HTMLInputElement | null>(null);

async function start(kind: "request" | "folder") {
  creating.value = kind;
  draft.value = "";
  await nextTick();
  input.value?.focus();
}

// ---------------------------------------------------------------- organize

function childrenOf(folder: string): TreeNode[] {
  if (!folder) return props.workspace?.tree ?? [];
  let found: TreeNode[] = [];
  const walk = (nodes: TreeNode[]) => {
    for (const n of nodes) {
      if (n.type !== "folder") continue;
      if (n.id === folder) found = n.children;
      else walk(n.children);
    }
  };
  walk(props.workspace?.tree ?? []);
  return found;
}

/** Turns "dropped before/after/into a node" into "move into folder at index", where the
 * index counts the target's children without the moved node (as pulpo-core expects). */
function onDrop(id: string, targetId: string, position: DropPosition) {
  const target = position === "into" ? targetId : parentOf(targetId);
  const siblings = childrenOf(target).filter((n) => n.id !== id);
  let index = siblings.length;
  if (position !== "into") {
    const at = siblings.findIndex((n) => n.id === targetId);
    index = at < 0 ? siblings.length : position === "after" ? at + 1 : at;
  }
  emit("move", id, target, index);
}

/** Rows handle their own drops; only the empty part of the tree lands here. */
function onDragOverEmpty(event: DragEvent) {
  if (!dragging.value) return;
  event.preventDefault();
  dropHint.value = null;
}

/** Dropping on the empty part of the tree moves to the end of the top level. */
function onDropOnEmpty(event: DragEvent) {
  const source = dragging.value;
  dragging.value = null;
  dropHint.value = null;
  if (!source) return;
  event.preventDefault();
  emit("move", source.id, "", childrenOf("").filter((n) => n.id !== source.id).length);
}

// ---------------------------------------------------------------- context menu

const menu = ref<{ node: TreeNode; x: number; y: number } | null>(null);
const confirmDelete = ref(false);

function openMenu(node: TreeNode, x: number, y: number) {
  confirmDelete.value = false;
  // Keep the menu inside the window.
  menu.value = { node, x: Math.min(x, window.innerWidth - 200), y: Math.min(y, window.innerHeight - 220) };
}

function closeMenu() {
  menu.value = null;
}

/** Right click in a collection that is not the active one: it becomes the active one and
 * the menu opens on what was clicked. */
async function menuIn(root: string, node: TreeNode, x: number, y: number) {
  emit("activate", root);
  await nextTick();
  openMenu(node, x, y);
}

/** Where a new request or folder goes: the folder's name (or the collection's). */
const targetName = computed(() => {
  if (!props.workspace) return "";
  if (!props.folderId) return props.workspace.name;
  let name = props.folderId;
  const find = (nodes: TreeNode[]) => {
    for (const n of nodes) {
      if (n.type !== "folder") continue;
      if (n.id === props.folderId) name = n.name;
      else find(n.children);
    }
  };
  find(props.workspace.tree);
  return name;
});

function countRequests(node: TreeNode): number {
  return node.type === "request" ? 1 : node.children.reduce((sum, child) => sum + countRequests(child), 0);
}

function act(
  action:
    | "rename"
    | "duplicate"
    | "delete"
    | "newRequest"
    | "newFolder"
    | "edit"
    | "curl"
    | "link"
    | "example"
    | "run"
    | "export"
    | "flow"
    | "chain",
) {
  const node = menu.value?.node;
  if (!node) return;
  if (action === "delete" && !confirmDelete.value) {
    confirmDelete.value = true;
    return;
  }
  closeMenu();
  if (action === "rename") startRenaming(node.id, node.name);
  else if (action === "edit") emit("editFolder", node.id);
  else if (action === "curl") emit("copyCurl", node.id);
  else if (action === "link") emit("copyLink", node.id);
  else if (action === "example") emit("addExample", node.id);
  else if (action === "run") emit("runFolder", node.id);
  else if (action === "export") emit("export", node.id);
  else if (action === "flow") emit("addToFlow", node.id);
  else if (action === "chain") emit("chainFolder", node.id);
  else if (action === "duplicate") emit("duplicate", node.id);
  else if (action === "delete") emit("delete", node);
  else {
    // New items go into the folder (or next to the request).
    emit("folder", node.type === "folder" ? node.id : parentOf(node.id));
    void start(action === "newRequest" ? "request" : "folder");
  }
}

function onWindowKey(event: KeyboardEvent) {
  if (event.key === "Escape") closeMenu();
}
onMounted(() => window.addEventListener("keydown", onWindowKey));
onBeforeUnmount(() => window.removeEventListener("keydown", onWindowKey));

function confirm() {
  const name = draft.value.trim();
  if (name && creating.value === "request") emit("newRequest", name);
  if (name && creating.value === "folder") emit("newFolder", name);
  creating.value = null;
}
</script>

<template>
  <aside class="sidebar">
    <template v-if="workspace">
      <div class="ws">
        <button class="ws-name" :title="workspace.root" @click="emit('folder', '')">{{ workspace.name }}</button>
        <button class="icon" :title="$t('Run the collection: iterations, data files, reports and load tests')" @click="emit('runFolder', '')">
          ▶
        </button>
        <button class="icon" :title="$t('Collection headers, auth, settings and scripts')" @click="emit('editFolder', '')">⚙</button>
        <button class="icon" :title="$t('Export as Postman, OpenAPI, a .http file or HTML documentation')" @click="emit('export', '')">⇪</button>
      </div>
      <div class="actions">
        <button @click="start('request')">{{ $t("+ Request") }}</button>
        <button @click="start('folder')">{{ $t("+ Folder") }}</button>
        <button :title="$t('Import Postman, Insomnia, Bruno, Hoppscotch, OpenAPI, HAR, .http or curl')" @click="emit('import')">
          {{ $t("Import") }}
        </button>
      </div>
      <input
        ref="searchBox"
        v-model="query"
        class="search"
        type="search"
        :placeholder="$t('Search requests, or paste a pulpo:// link (Ctrl+K)')"
        spellcheck="false"
        @keydown.esc="query = ''"
        @keydown.enter="query.trim().startsWith('pulpo://') && (emit('link', query.trim()), (query = ''))"
      />
      <input
        v-if="creating"
        ref="input"
        v-model="draft"
        class="draft"
        :placeholder="creating === 'request' ? $t('Request name in “{0}”, then Enter', { 0: targetName }) : $t('Folder name in “{0}”, then Enter', { 0: targetName })"
        @keydown.enter="confirm"
        @keydown.esc="creating = null"
        @blur="creating = null"
      />
      <nav ref="treeNav" :style="persistent ? { flex: `${100 - flowsShare} 1 0` } : undefined" @dragover="onDragOverEmpty" @drop="onDropOnEmpty">
        <template v-for="c in blocks" :key="c.root">
        <div
          v-if="persistent && !(words.length && !c.active)"
          class="collection"
          :class="{ active: c.active }"
          :title="c.root"
          role="button"
          tabindex="0"
          @click="flipCollection(c)"
          @keydown.enter="flipCollection(c)"
        >
          <span class="chev">{{ isOpen(c) || words.length ? "▾" : "▸" }}</span>
          <svg class="stack" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7.5 12 4l8 3.5-8 3.5zM4 12l8 3.5 8-3.5M4 16.5 12 20l8-3.5" /></svg>
          <span class="c-name">{{ c.name }}</span>
          <button
            class="c-close"
            :class="{ armed: closingRoot === c.root }"
            :title="$t('Close the collection (its files stay as they are)')"
            @click.stop="emit('closeCollection', c.root)"
          >
            ✕
          </button>
        </div>
        <template v-if="c.active && (isOpen(c) || words.length || !persistent)">
        <TreeView
          :key="workspace.root"
          :nodes="visibleTree"
          :selected-id="selectedId"
          :folder-id="folderId"
          :dirty="dirty"
          :expand-all="words.length > 0"
          :organizable="words.length === 0"
          :start-closed="requestCount > BIG_COLLECTION"
          @select="emit('select', $event)"
          @folder="emit('folder', $event)"
          @open-folder="emit('editFolder', $event)"
          @menu="openMenu"
          @rename="(id, name) => emit('rename', id, name)"
          @drop="onDrop"
        />
        <p v-if="!workspace.tree.length" class="empty">{{ $t("Empty workspace. Add a request to start.") }}</p>
        <p v-else-if="!visibleTree.length" class="empty">{{ $t("No request matches “{0}”.", { 0: query }) }}</p>
        </template>
        <div v-else-if="!c.active && isOpen(c) && !words.length" class="other-tree">
        <TreeView
          :key="c.root"
          :nodes="c.tree"
          selected-id=""
          folder-id=""
          :dirty="new Set()"
          :expand-all="false"
          :organizable="false"
          :start-closed="true"
          @select="emit('selectIn', c.root, $event)"
          @open-folder="emit('activate', c.root)"
          @menu="(node, x, y) => menuIn(c.root, node, x, y)"
        />
        </div>
        </template>
      </nav>
      <div
        v-if="persistent"
        class="split"
        role="separator"
        aria-orientation="horizontal"
        :title="$t('Drag to share the height between requests and flows; double-click resets it')"
        @mousedown="startSplit"
        @dblclick="resetSplit"
      ></div>
      <section v-if="persistent" ref="flowsSection" class="flows" :style="{ flex: `${flowsShare} 1 0` }" :aria-label="$t('Flows')">
        <h4>
          <span>{{ $t("Flows") }}</span>
          <span class="flow-actions">
            <button class="icon" :title="$t('New flow from a HAR capture: what the browser did, chained')" @click="emit('flowFromHar')">⤓</button>
            <button class="icon" :title="$t('Ask your AI for a flow')" @click="emit('askFlow')">✦</button>
            <button class="icon" :title="$t('New flow: a feature told as a sequence of requests')" @click="startFlow">+</button>
          </span>
        </h4>
        <input
          v-if="newFlowName !== null"
          v-model="newFlowName"
          class="search"
          :placeholder="$t('Flow name, e.g. Book a telemedicine visit')"
          spellcheck="false"
          @keydown.enter="confirmFlow"
          @keydown.esc="newFlowName = null"
          @blur="newFlowName = null"
        />
        <button
          v-for="f in flows"
          :key="f.id"
          class="flow-item"
          :class="{ on: f.id === openFlowId }"
          :title="f.description || f.name"
          @click="emit('openFlow', f.id)"
        >
          <span class="flow-icon">⇢</span>{{ f.name }}<span class="count">{{ f.steps.length }}</span>
        </button>
        <p v-if="!flows.length && newFlowName === null" class="empty">
          {{ $t("Chain existing requests into a feature (login → search → book) without copying them.") }}
        </p>
      </section>
      <p v-if="workspace.tree.length && !words.length" class="tip">{{ $t("Drag to move · double-click or F2 to rename · right-click for more") }}</p>
      <footer :title="workspace.root">
        <span class="dot" :class="{ off: !persistent }"></span>
        {{ persistent ? workspace.root : $t("In memory: changes are not saved") }}
      </footer>
    </template>

    <div v-if="menu" class="menu-backdrop" @click="closeMenu" @contextmenu.prevent="closeMenu">
      <div class="menu card" role="menu" :style="{ left: `${menu.x}px`, top: `${menu.y}px` }" @click.stop>
        <button role="menuitem" @click="act('rename')">{{ $t("Rename") }} <kbd>F2</kbd></button>
        <button role="menuitem" @click="act('duplicate')">{{ $t("Duplicate") }}</button>
        <button v-if="menu.node.type === 'request'" role="menuitem" @click="act('curl')">{{ $t("Copy as curl") }}</button>
        <button v-if="menu.node.type === 'request' && persistent" role="menuitem" @click="act('link')">
          {{ $t("Copy link (pulpo://)") }}
        </button>
        <button v-if="menu.node.type === 'request'" role="menuitem" @click="act('example')">{{ $t("Add example") }}</button>
        <button v-if="menu.node.type === 'request' && persistent" role="menuitem" @click="act('flow')">{{ $t("Add to flow…") }}</button>
        <template v-if="menu.node.type === 'folder'">
          <button role="menuitem" @click="act('run')">{{ $t("Run folder…") }}</button>
          <button role="menuitem" @click="act('edit')">{{ $t("Headers, auth, settings…") }}</button>
          <button role="menuitem" @click="act('export')">{{ $t("Export folder…") }}</button>
          <button v-if="persistent" role="menuitem" @click="act('chain')">{{ $t("Make a flow from this folder…") }}</button>
          <button role="menuitem" @click="act('newRequest')">{{ $t("New request here") }}</button>
          <button role="menuitem" @click="act('newFolder')">{{ $t("New folder here") }}</button>
        </template>
        <hr />
        <button role="menuitem" class="danger" :class="{ armed: confirmDelete }" @click="act('delete')">
          <template v-if="!confirmDelete">{{ $t("Delete") }}</template>
          <template v-else-if="menu.node.type === 'folder'">
            {{ $t("Click again: delete the folder and its {0} request(s)", { 0: countRequests(menu.node) }) }}
          </template>
          <template v-else>{{ $t("Click again to delete") }}</template>
        </button>
      </div>
    </div>
  </aside>
</template>

<style scoped>
.tip {
  margin: 0;
  font-size: 11px;
  color: var(--muted);
  opacity: 0.8;
}
.menu-backdrop {
  position: fixed;
  inset: 0;
  z-index: 30;
}
.menu {
  position: fixed;
  min-width: 190px;
  max-width: 280px;
  padding: 6px;
  display: flex;
  flex-direction: column;
  gap: 2px;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.25);
}
.menu button {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--text);
  padding: 7px 10px;
  text-align: left;
  cursor: pointer;
  font-size: 13px;
}
.menu button:hover {
  background: var(--surface-2);
}
.menu .danger {
  color: var(--m-delete);
}
.menu .danger.armed {
  background: rgba(220, 70, 70, 0.12);
}
.menu hr {
  border: 0;
  border-top: 1px solid var(--border);
  margin: 4px 0;
}
kbd {
  font: 11px var(--mono);
  color: var(--muted);
}
.sidebar {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 16px 12px;
  background: var(--surface);
  border-right: 1px solid var(--border);
  min-width: 0;
  min-height: 0;
}
.brand {
  display: flex;
  align-items: center;
  gap: 10px;
  font-weight: 700;
  font-size: 17px;
  padding: 0 6px 4px;
}
.ws {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.ws-name {
  flex: 1 1 100%;
  min-width: 0;
  border: 0;
  background: transparent;
  text-align: left;
  font-weight: 600;
  padding: 4px 6px;
  border-radius: 6px;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ws-name:hover {
  background: var(--surface-2);
}
.icon {
  border: 1px solid var(--border);
  background: var(--surface);
  border-radius: 6px;
  cursor: pointer;
  padding: 2px 8px;
}
.actions {
  display: flex;
  gap: 6px;
}
.actions button {
  flex: 1;
  border: 1px dashed var(--border);
  background: transparent;
  border-radius: 8px;
  padding: 6px;
  color: var(--muted);
  cursor: pointer;
}
.actions button:hover {
  border-color: var(--accent);
  color: var(--accent);
}
.search {
  border: 1px solid var(--border);
  background: var(--surface-2);
  border-radius: 8px;
  padding: 7px 10px;
  outline: none;
}
.search:focus {
  border-color: var(--accent);
}
.draft {
  border: 1px solid var(--accent);
  border-radius: 8px;
  background: var(--surface-2);
  padding: 7px 10px;
  outline: none;
}
nav {
  flex: 1;
  overflow: auto;
  min-height: 0;
}
.empty {
  color: var(--muted);
  font-size: 13px;
  padding: 0 6px;
}
footer {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 6px;
  font-size: 12px;
  color: var(--muted);
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.dot {
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--ok);
}
.dot.off {
  background: var(--m-post);
}
.collection {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 6px 0 2px;
  padding: 6px 6px;
  border-radius: 8px;
  cursor: pointer;
  user-select: none;
  color: var(--muted);
  font-size: 12.5px;
  font-weight: 600;
}
.collection:hover {
  background: var(--bg);
}
.collection.active {
  color: var(--text);
}
.collection .chev {
  width: 12px;
  text-align: center;
}
.collection .stack {
  flex: none;
  width: 16px;
  height: 16px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.6;
  stroke-linejoin: round;
}
.c-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.c-close {
  visibility: hidden;
  border: none;
  background: none;
  color: var(--muted);
  border-radius: 4px;
  padding: 0 5px;
  cursor: pointer;
}
.collection:hover .c-close,
.c-close.armed {
  visibility: visible;
}
.c-close:hover {
  color: var(--text);
  background: var(--surface-2);
}
.c-close.armed {
  color: var(--m-delete);
}
.flows {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 4px 4px 4px;
  min-height: 0;
  overflow-y: auto;
}
.split {
  flex: none;
  height: 9px;
  margin: 0 -4px;
  cursor: row-resize;
  background: linear-gradient(var(--border), var(--border)) center / 100% 1px no-repeat;
}
.split:hover {
  background: linear-gradient(var(--accent), var(--accent)) center / 100% 2px no-repeat;
}
.flows h4 {
  position: sticky;
  top: 0;
  z-index: 1;
  background: var(--surface);
  padding-top: 4px;
  padding-bottom: 4px;
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin: 0 0 4px;
  padding: 0 6px;
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.06em;
  color: var(--muted);
}
.flow-item {
  display: flex;
  align-items: center;
  gap: 6px;
  border: 0;
  background: transparent;
  color: inherit;
  text-align: left;
  padding: 5px 8px;
  border-radius: 6px;
  cursor: pointer;
  font: inherit;
  font-size: 13px;
}
.flow-item:hover,
.flow-item.on {
  background: var(--surface-2);
}
.flow-icon {
  color: var(--accent);
}
.flow-item .count {
  margin-left: auto;
  font-size: 11px;
  color: var(--muted);
}
.contracts-btn {
  position: relative;
}
.badge {
  position: absolute;
  top: -4px;
  right: -6px;
  min-width: 14px;
  height: 14px;
  border-radius: 7px;
  background: var(--m-delete);
  color: #fff;
  font-size: 10px;
  line-height: 14px;
  text-align: center;
  padding: 0 3px;
}
.ai-on {
  color: var(--accent);
}
</style>
