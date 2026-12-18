<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, shallowReactive, watch, watchEffect, type ComputedRef } from "vue";
import { varContext } from "./varContext";
import Sidebar from "./components/Sidebar.vue";
import MenuButton from "./components/MenuButton.vue";
import ActivityBar, { type SideView, type Tool } from "./components/ActivityBar.vue";
import EnvironmentsSide from "./components/EnvironmentsSide.vue";
import HistorySide from "./components/HistorySide.vue";
import RequestEditor from "./components/RequestEditor.vue";
import ResponseViewer from "./components/ResponseViewer.vue";
import WebSocketPanel from "./components/WebSocketPanel.vue";
import SsePanel from "./components/SsePanel.vue";
import MqttPanel from "./components/MqttPanel.vue";
import EnvironmentPanel from "./components/EnvironmentPanel.vue";
import CookiesPanel from "./components/CookiesPanel.vue";
import TokensPanel from "./components/TokensPanel.vue";
import FolderEditor from "./components/FolderEditor.vue";
import RunnerPanel from "./components/RunnerPanel.vue";
import CodePanel from "./components/CodePanel.vue";
import ImportDialog from "./components/ImportDialog.vue";
import ExportDialog from "./components/ExportDialog.vue";
import GitPanel from "./components/GitPanel.vue";
import FlowView from "./components/FlowView.vue";
import ContractsPanel from "./components/ContractsPanel.vue";
import MockPanel from "./components/MockPanel.vue";
import AiPanel from "./components/AiPanel.vue";
import ChatPanel from "./components/ChatPanel.vue";
import GitAccountsPanel from "./components/GitAccountsPanel.vue";
import HistoryPanel from "./components/HistoryPanel.vue";
import CapturePanel from "./components/CapturePanel.vue";
import PushPanel from "./components/PushPanel.vue";
import UpdateNotice from "./components/UpdateNotice.vue";
import AboutExtras from "./components/AboutExtras.vue";
import PluginsPanel from "./components/PluginsPanel.vue";
import OpenApiEditor from "./components/OpenApiEditor.vue";
import CommandPalette, { type PaletteItem } from "./components/CommandPalette.vue";
import { AUTHOR, AUTHOR_URL, bugReportUrl, REPO_URL } from "./about";
import { applyPasted, parsePaste } from "./paste";
import { LOCALES, locale, setLocale, t, type Locale } from "./i18n";
import { resolveText } from "./variables";
import { applyPathParams } from "./params";
import { applyAuth, asSendError, coreInfo, isEventStream, isMqtt, isWebSocketUrl, resolveAuth, type CoreInfo, type HttpResponse, type SendError } from "./core";
import {
  asCollectionError,
  backend,
  inheritedAuth,
  inheritedHeaders,
  inheritedSettings,
  remapId,
  type FolderMeta,
  toEntry,
  type Organized,
  type CollectionError,
  type Environment,
  type RequestEntry,
  type TestResult,
  type TreeNode,
  type Workspace,
  type Flow,
  type RunOptions,
  type HistoryEntry as SentEntry,
  type HarFlow,
  type LicenseState,
} from "./workspace";

interface Result {
  response: HttpResponse | null;
  error: SendError | null;
  sending: boolean;
  tests: TestResult[];
  logs: string[];
  scriptErrors: string[];
}

const EMPTY: Result = { response: null, error: null, sending: false, tests: [], logs: [], scriptErrors: [] };
const HISTORY_SIZE = 10;

interface HistoryEntry {
  at: Date;
  result: Result;
}

type RequestNode = Extract<TreeNode, { type: "request" }>;

const LAST_ROOT = "pulpo.lastWorkspace";
/** A window opened from another one (B9.3): `?ws=<root>&req=<id>`. It opens that collection
 * only and leaves alone what the main window remembers (open collections, tabs, last one). */
const startup = new URLSearchParams(location.search);
const SECONDARY = startup.has("ws");
const RECENT_ROOTS = "pulpo.recentWorkspaces";

/** Workspaces opened on this machine, newest first: where pulpo:// links are looked for. */
function recentRoots(): string[] {
  try {
    const list = JSON.parse(localStorage.getItem(RECENT_ROOTS) ?? "[]");
    return Array.isArray(list) ? list.filter((r): r is string => typeof r === "string") : [];
  } catch {
    return [];
  }
}

function rememberRoot(root: string) {
  try {
    if (!SECONDARY) localStorage.setItem(LAST_ROOT, root);
    const list = [root, ...recentRoots().filter((r) => r !== root)].slice(0, 20);
    localStorage.setItem(RECENT_ROOTS, JSON.stringify(list));
  } catch {
    /* storage unavailable: links then ask for the folder */
  }
}

const workspace = ref<Workspace | null>(null);
const saved = reactive(new Map<string, string>());
const selectedId = ref("");
const folderId = ref("");
/** Last responses per request, newest first. In memory only: responses can hold sensitive data. */
const history = reactive<Record<string, HistoryEntry[]>>({});
const historyPick = reactive<Record<string, number>>({});
const sending = reactive(new Set<string>());
const openTabs = ref<string[]>([]);
const sidebar = ref<InstanceType<typeof Sidebar> | null>(null);
const showShortcuts = ref(false);
const problem = ref<CollectionError | null>(null);
const showImport = ref(false);
/** Folder being exported ("" = the whole collection); null = dialog closed. */
const exporting = ref<string | null>(null);
const showGit = ref(false);
const showGitAccounts = ref(false);
const gitPanel = ref<InstanceType<typeof GitPanel> | null>(null);

// ---- API contracts
const showContracts = ref(false);
const showMock = ref(false);
const showAbout = ref(false);
const updates = ref<InstanceType<typeof UpdateNotice> | null>(null);
/** "Licensed to Acme" in the status bar; nothing for personal use. */
const licensedTo = ref("");
function onLicense(state: LicenseState) {
  licensedTo.value = state.license && !state.license.expired ? state.license.company : "";
}
const showPalette = ref(false);

/** Folder names of every request ("Orders / Admin"), for the palette. */
const folderLabels = computed(() => {
  const out = new Map<string, string>();
  const walk = (nodes: TreeNode[], path: string[]) => {
    for (const n of nodes) {
      if (n.type === "folder") walk(n.children, [...path, n.name]);
      else out.set(n.id, path.join(" / "));
    }
  };
  walk(workspace.value?.tree ?? [], []);
  return out;
});

const PROTOCOL_BADGES: Record<string, string> = {
  graphql: "GQL",
  websocket: "WS",
  grpc: "gRPC",
  soap: "SOAP",
  sse: "SSE",
  socketio: "SIO",
  mqtt: "MQTT",
};

const paletteItems = computed<PaletteItem[]>(() => {
  const items: PaletteItem[] = requests.value.map((n) => ({
    id: `request:${n.id}`,
    label: n.name,
    group: "Request",
    hint: folderLabels.value.get(n.id) ?? "",
    badge: n.protocol === "http" ? n.request.method : PROTOCOL_BADGES[n.protocol] ?? n.protocol.toUpperCase(),
    run: () => select(n),
  }));
  for (const f of flows.value) {
    items.push({ id: `flow:${f.id}`, label: f.name, group: "Flow", run: () => openFlow(f.id) });
  }
  items.push({ id: "env:", label: t("No environment"), group: "Environment", run: () => (activeEnvId.value = "") });
  for (const env of environments.value) {
    items.push({ id: `env:${env.id}`, label: t("Use {0}", { 0: env.name }), group: "Environment", run: () => (activeEnvId.value = env.id) });
  }
  // English text in, shown translated and still found by its English words.
  const action = (id: string, text: string, run: () => void, hint = "") =>
    items.push({ id: `action:${id}`, label: t(text), keywords: text, group: "Action", hint, run });
  if (selected.value) {
    action("send", "Send the request", () => void send(), "Ctrl+Enter");
    action("save", "Save the request", () => void save(), "Ctrl+S");
    action("close", "Close the tab", () => closeShownTab(), "Ctrl+W");
    action("code", "Show the request as code", () => (showCode.value = true));
    action("curl", "Copy as curl", () => void copyCurl(selectedId.value));
  }
  action("new-request", "New request", () => void newRequest(t("New request")));
  action("new-folder", "New folder", () => void newFolder(t("New folder")));
  action("import", "Import…", () => (showImport.value = true), t("Postman, OpenAPI, curl…"));
  action("export", "Export…", () => (exporting.value = ""), t("Postman, OpenAPI, .http, HTML"));
  action("run", "Run the collection", () => openRunner(""));
  action("envs", "Manage environments", () => (showEnvironments.value = true));
  action("cookies", "Cookies", () => (showCookies.value = true));
  action("tokens", "OAuth 2.0 tokens", () => (showTokens.value = true));
  if (backend.persistent) {
    action("git", "Git: changes and commit", () => (showGit.value = true));
    action("contracts", "API contracts", () => (showContracts.value = true), "OpenAPI, .proto, WSDL, GraphQL");
    action("mock", "Mock server", () => (showMock.value = true));
    action("ai", "Your AI", () => (showAi.value = true));
    action("chat", "Chat with your AI", () => (showChat.value = true));
    action("history", "History", () => (showHistory.value = true));
    action("capture", "Capture traffic", () => (showCapture.value = true));
    if (backend.pushSubscribe) action("push", "Push notifications", () => (showPush.value = true));
    action("plugins", "Plugins", () => (showPlugins.value = true));
    action("open", "Open another folder", () => void openFolder());
  }
  const toggleTheme = () => (theme.value = theme.value === "dark" ? "light" : "dark");
  if (theme.value === "dark") action("theme", "Switch to light theme", toggleTheme);
  else action("theme", "Switch to dark theme", toggleTheme);
  action("shortcuts", "Keyboard shortcuts", () => (showShortcuts.value = true), "Ctrl+/");
  if (layout.value === "side") action("layout", "Response below the request", toggleLayout, "Ctrl+Shift+L");
  else action("layout", "Response next to the request", toggleLayout, "Ctrl+Shift+L");
  if (backend.openWindow && workspace.value) action("window", "New window", () => void openInWindow(selectedId.value || null));
  action("about", "About Pulpo", () => (showAbout.value = true));
  if (backend.updateCheck) action("update", "Check for updates", () => {
    showAbout.value = true;
    void updates.value?.check(false);
  });
  action("bug", "Report a bug", () => openLink(bugReportUrl(info.value?.version ?? "", info.value?.os, info.value?.arch)));
  for (const l of LOCALES) {
    if (l.code !== locale.value) {
      // "Language" in English too, for whoever lands in a language they cannot read.
      items.push({ id: `lang:${l.code}`, label: `${t("Language")}: ${l.name}`, group: t("Language"), hint: "Language", run: () => void setLocale(l.code) });
    }
  }
  return items;
});

function openLink(url: string) {
  if (backend.openLink) void backend.openLink(url);
  else window.open(url, "_blank", "noopener");
}
/** The OpenAPI file open in the editor (relative to the workspace). */
const editingContract = ref<string | null>(null);
/** Folders out of step with their contract (checked in the background on open). */
const driftCount = ref(0);
async function checkDrift() {
  const ws = workspace.value;
  if (!ws || !backend.syncStatus) return;
  try {
    const status = await backend.syncStatus(ws.root);
    driftCount.value = status.filter(
      (s) => "Ok" in s && (s.Ok.added.length || s.Ok.removed.length || s.Ok.changed.length),
    ).length;
  } catch {
    driftCount.value = 0;
  }
}
watch(() => workspace.value?.root, () => void checkDrift(), { immediate: true });
async function afterContracts() {
  await organize(async () => {});
  await loadFlows();
  await checkDrift();
}

// ---- flows
const flows = ref<Flow[]>([]);
/** The flow open in the main area; null = none. */
const flowView = ref<string | null>(null);
/** Request id → names of the flows that use it. */
const flowUsage = ref<Record<string, string[]>>({});
/** A request waiting for the user to pick the flow it goes into. */
const addingToFlow = ref<string | null>(null);

async function loadFlows() {
  const ws = workspace.value;
  if (!ws || !backend.listFlows) return;
  try {
    flows.value = await backend.listFlows(ws.root);
    flowUsage.value = (await backend.flowUsage?.(ws.root)) ?? {};
  } catch {
    flows.value = [];
  }
}
watch(() => workspace.value?.root, () => void loadFlows(), { immediate: true });

function openFlow(id: string) {
  editingFolder.value = null;
  runnerFolder.value = null;
  flowView.value = id;
}

async function newFlow(name: string) {
  const ws = workspace.value;
  if (!ws || !backend.createFlow) return;
  try {
    const created = await backend.createFlow(ws.root, name);
    await loadFlows();
    openFlow(created.id);
  } catch (e) {
    problem.value = { kind: "io", message: String(e) };
  }
}

async function addToFlow(flowId: string, name?: string) {
  const ws = workspace.value;
  const requestId = addingToFlow.value;
  if (!ws || !requestId || !backend.addFlowStep) return;
  try {
    const target = flowId || (await backend.createFlow!(ws.root, name || t("New flow"))).id;
    await backend.addFlowStep(ws.root, target, requestId);
    addingToFlow.value = null;
    await loadFlows();
    openFlow(target);
    flowKey.value++;
  } catch (e) {
    problem.value = { kind: "io", message: String(e) };
  }
}
const newFlowForStep = ref("");

/** "Make a flow from this folder": the folder waiting for confirmation, and the result. */
const chaining = ref<{ folder: string; name: string; run: boolean; busy: boolean; result: string } | null>(null);
function startChain(folderId: string) {
  let name = "";
  walk(workspace.value?.tree ?? [], (n) => {
    if (n.type === "folder" && n.id === folderId) name = n.name;
  });
  chaining.value = { folder: folderId, name: name || t("Flow"), run: false, busy: false, result: "" };
}
async function confirmChain() {
  const c = chaining.value;
  const ws = workspace.value;
  if (!c || !ws || !backend.chainToFlow) return;
  c.busy = true;
  try {
    const [id, text] = await backend.chainToFlow(ws.root, c.folder, activeEnvId.value, c.run, c.name);
    c.result = text;
    await loadFlows();
    openFlow(id);
    flowKey.value++;
  } catch (e) {
    c.result = String(e);
  }
  c.busy = false;
}
/** Bumped to reload the open flow after it changes elsewhere. */
const flowKey = ref(0);

/** The first flow that uses a request. */
function openFlowOf(requestId: string) {
  const name = flowUsage.value[requestId]?.[0];
  const found = flows.value.find((f) => f.name === name);
  if (found) openFlow(found.id);
}

function openRequestFromFlow(id: string) {
  flowView.value = null;
  const node = requests.value.find((n) => n.id === id);
  if (node) select(toEntry(node));
}
const importDialog = ref<InstanceType<typeof ImportDialog> | null>(null);
const importBlocked = computed(() =>
  dirty.value.size ? `Save your ${dirty.value.size} unsaved request(s) first (Ctrl+S), so the import does not overwrite them.` : null,
);

async function runImport(source: { path?: string; text?: string }) {
  const ws = workspace.value;
  if (!ws || !backend.importInto) return;
  try {
    folderId.value = existingFolder(folderId.value);
    const summary = await backend.importInto(ws.root, folderId.value, source);
    const keep = selectedId.value;
    adopt(await backend.open(ws.root));
    if (requests.value.some((n) => n.id === keep)) selectedId.value = keep;
    folderId.value = summary.folderId;
    importDialog.value?.show({ summary });
  } catch (e) {
    importDialog.value?.show({ error: String(e) });
  }
}

async function importFile() {
  const path = await backend.pickImportFile?.();
  if (path) await runImport({ path });
  else importDialog.value?.show({});
}

const confirmDelete = ref(false);
const environments = ref<Environment[]>([]);
const activeEnvId = ref("");
/** Values scripts set for the active environment; they win over it (as in pulpo-core). */
const localValues = ref<Record<string, string>>({});

async function loadLocalValues() {
  const ws = workspace.value;
  if (!ws) return;
  try {
    localValues.value = await backend.localValues(ws.root, activeEnvId.value);
  } catch {
    localValues.value = {};
  }
}
watch([() => workspace.value?.root, activeEnvId], loadLocalValues, { immediate: true });

// What the editors use to colour {{variables}} and show their values.
watchEffect(() => {
  const env = environments.value.find((e) => e.id === activeEnvId.value);
  varContext.value = { environment: env?.name ?? "", variables: env?.variables ?? [], local: localValues.value };
});
const showEnvironments = ref(false);
const showCookies = ref(false);
const showTokens = ref(false);
const showCode = ref(false);
/** A short message in the top bar ("Copied as curl"). */
const notice = ref("");
function flash(message: string) {
  notice.value = message;
  setTimeout(() => (notice.value = notice.value === message ? "" : notice.value), 2000);
}

const requestEditor = ref<InstanceType<typeof RequestEditor> | null>(null);

/** Keeps the shown response next to the request, named after its status. */
async function saveExample(response: HttpResponse) {
  const ws = workspace.value;
  const node = selected.value;
  if (!ws || !node) return;
  try {
    await backend.saveExample(ws.root, node.id, {
      id: "",
      name: `${response.status} ${response.statusText}`.trim(),
      status: response.status,
      headers: response.headers.filter((h) => h.name.toLowerCase() === "content-type"),
      body: response.bodyBase64 ? "" : response.body,
    });
    pinTab(node.id);
    requestEditor.value?.openExamples(false);
    flash(t("Saved as an example: see the Examples tab"));
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

/** "Open request" from a runner result. */
function openFromRunner(id: string) {
  runnerFolder.value = null;
  selectedId.value = id;
  pinTab(id);
}

/** "Add example" from the tree: open the request with a new example to fill in. */
async function addExample(id: string) {
  editingFolder.value = null;
  runnerFolder.value = null;
  selectedId.value = id;
  pinTab(id);
  await nextTick();
  requestEditor.value?.openExamples(true);
}

/** A test made from the response filter goes to the end of the request's test script. */
function addTest(code: string) {
  const node = selected.value;
  if (!node) return;
  const current = node.scripts.test.trimEnd();
  node.scripts.test = current ? `${current}\n\n${code}` : code;
  flash(t("Test added: see the Tests tab, then save"));
}

/** A pulpo:// link waiting for its workspace folder to be picked. */
const pendingLink = ref<{ text: string; name: string; repo: string; workspace: string } | null>(null);

async function copyLink(id: string) {
  const ws = workspace.value;
  if (!ws || !backend.requestLink) return;
  try {
    await navigator.clipboard.writeText(await backend.requestLink(ws.root, id));
    flash(t("Link copied: whoever has this repository can open it in Pulpo"));
  } catch (e) {
    problem.value = { kind: "io", message: String(e) };
  }
}

/** Opens the request of a pulpo:// link, in this workspace or another known one. */
/** The last link followed: Windows and Linux deliver a clicked link twice (the
 * single-instance and deep-link plugins), and opening a workspace twice at once races. */
let lastLink = { text: "", at: 0 };

async function followLink(text: string, roots = recentRoots()) {
  if (!backend.resolveLink) return;
  const key = text.trim().replace("pulpo://open/?", "pulpo://open?");
  if (key === lastLink.text && Date.now() - lastLink.at < 2000) return;
  lastLink = { text: key, at: Date.now() };
  try {
    const current = workspace.value?.root;
    const candidates = current ? [current, ...roots.filter((r) => r !== current)] : roots;
    const target = await backend.resolveLink(text, candidates);
    if (!target.root) {
      pendingLink.value = { text, ...target.link };
      return;
    }
    pendingLink.value = null;
    if (target.root !== current) {
      if (dirty.value.size) {
        problem.value = {
          kind: "io",
          message: t("Save your {0} unsaved request(s) first (Ctrl+S): the link opens another workspace.", { 0: dirty.value.size }),
        };
        return;
      }
      await openRoot(target.root);
    }
    const node = requests.value.find((n) => n.id === target.link.request);
    if (node) select(toEntry(node));
    else problem.value = { kind: "io", message: t("The link's request is not in this workspace any more ({0}).", { 0: target.link.request }) };
  } catch (e) {
    problem.value = { kind: "io", message: String(e) };
  }
}

/** The link's workspace is not known here yet: the user points at their clone. */
async function pickLinkFolder() {
  const pending = pendingLink.value;
  const root = await backend.pickFolder();
  if (!pending || !root) return;
  const target = await backend.resolveLink!(pending.text, [root]);
  if (target.root) await followLink(pending.text, [root]);
  else
    problem.value = {
      kind: "io",
      message: `That folder is not ${pending.name || "the link's workspace"}${pending.repo ? ` (${pending.repo}${pending.workspace ? `, folder ${pending.workspace}` : ""})` : ""}.`,
    };
}

/** "Copy as curl" from the tree: no variables resolved, no secrets. */
async function copyCurl(id: string) {
  const ws = workspace.value;
  const node = requests.value.find((n) => n.id === id);
  if (!ws || !node) return;
  try {
    const code = await backend.generateCode(ws.root, toEntry(node), activeEnvId.value, "curl", {
      resolve: false,
      includeSecrets: false,
    });
    await navigator.clipboard.writeText(code);
    problem.value = null;
    flash(t("Copied “{0}” as curl", { 0: node.name }));
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}
/** The folder being edited ("" = the collection); null = editing requests. */
const editingFolder = ref<string | null>(null);
/** The folder whose runner is open ("" = the whole collection). */
const runnerFolder = ref<string | null>(null);
watch(editingFolder, (id) => {
  if (id !== null) {
    runnerFolder.value = null;
    flowView.value = null;
  }
});
function openRunner(id: string) {
  editingFolder.value = null;
  flowView.value = null;
  runnerFolder.value = id;
}
const folderEditor = ref<InstanceType<typeof FolderEditor> | null>(null);

/** Keeps the tree in step with a saved folder, so requests show what they inherit. */
function onFolderSaved(folderId: string, meta: FolderMeta) {
  const ws = workspace.value;
  if (!ws) return;
  let target: { headers?: FolderMeta["headers"]; auth?: FolderMeta["auth"]; settings?: FolderMeta["settings"] } = ws;
  if (folderId) walk(ws.tree, (n) => n.type === "folder" && n.id === folderId && (target = n));
  target.headers = meta.headers;
  target.auth = meta.auth;
  target.settings = meta.settings;
}

const envKey = () => `pulpo.env:${workspace.value?.root ?? ""}`;
watch(activeEnvId, (id) => {
  if (workspace.value) localStorage.setItem(envKey(), id);
});

/** Values shown in previews. Secrets are masked; in the app their real values never reach the UI. */
const previewVars = computed(() => {
  const env = environments.value.find((e) => e.id === activeEnvId.value);
  const vars: Record<string, string> = {};
  for (const v of env?.variables ?? []) {
    if (v.secret) {
      if (v.hasValue) vars[v.name] = "••••••";
    } else {
      vars[v.name] = v.value;
    }
  }
  return vars;
});

const selectedInheritedAuth = computed(() =>
  workspace.value && selected.value
    ? inheritedAuth(workspace.value, selected.value.id)
    : { auth: { type: "none" as const }, sourceId: "", sourceName: "", found: false },
);

const selectedInheritedHeaders = computed(() =>
  workspace.value && selected.value ? inheritedHeaders(workspace.value, selected.value.id) : [],
);

const selectedInheritedSettings = computed(() =>
  workspace.value && selected.value
    ? inheritedSettings(workspace.value, selected.value.id)
    : inheritedSettings({ root: "", name: "", tree: [] }, ""),
);

const preview = computed(() => {
  const node = selected.value;
  if (!node) return null;
  const missing = new Set<string>();
  const pathed = applyPathParams(
    resolveText(node.request.url, previewVars.value, missing, true),
    node.request.pathParams.map((p) => ({ name: p.name, value: resolveText(p.value, previewVars.value, missing, true) })),
  );
  for (const h of node.request.headers.filter((h) => h.enabled)) {
    resolveText(h.name, previewVars.value, missing, true);
    resolveText(h.value, previewVars.value, missing, true);
  }
  if (node.request.form) {
    for (const f of node.request.form.fields.filter((f) => f.enabled)) {
      resolveText(f.name, previewVars.value, missing, true);
      resolveText(f.value, previewVars.value, missing, true);
    }
  } else if (node.request.bodyFile != null) {
    resolveText(node.request.bodyFile, previewVars.value, missing, true);
  } else if (node.request.body) {
    resolveText(node.request.body, previewVars.value, missing, true);
  }
  const auth = resolveAuth(node.request.auth ?? selectedInheritedAuth.value.auth, (text) =>
    resolveText(text, previewVars.value, missing, true),
  );
  // Only the URL is shown, so headers added by the auth are thrown away.
  const url = applyAuth(pathed, [...node.request.headers], auth);
  return { url, changed: url !== node.request.url, missing: [...missing].sort() };
});

async function loadEnvironments() {
  if (!workspace.value) return;
  try {
    environments.value = await backend.listEnvironments(workspace.value.root);
    const remembered = localStorage.getItem(envKey());
    const ids = environments.value.map((e) => e.id);
    activeEnvId.value =
      remembered !== null && (remembered === "" || ids.includes(remembered)) ? remembered : (ids[0] ?? "");
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

async function saveEnvironment(env: Environment) {
  if (!workspace.value) return;
  try {
    await backend.saveEnvironment(workspace.value.root, env);
    environments.value = await backend.listEnvironments(workspace.value.root);
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

async function createEnvironment(name: string) {
  if (!workspace.value) return;
  try {
    const env = await backend.createEnvironment(workspace.value.root, name);
    environments.value = await backend.listEnvironments(workspace.value.root);
    activeEnvId.value = env.id;
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

async function deleteEnvironment(id: string) {
  if (!workspace.value) return;
  try {
    await backend.deleteEnvironment(workspace.value.root, id);
    environments.value = await backend.listEnvironments(workspace.value.root);
    if (activeEnvId.value === id) activeEnvId.value = environments.value[0]?.id ?? "";
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}
const info = ref<CoreInfo | null>(null);
const theme = ref<"light" | "dark">(window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");

watch(theme, (value) => document.documentElement.setAttribute("data-theme", value), { immediate: true });

function walk(nodes: TreeNode[], visit: (node: TreeNode) => void) {
  for (const node of nodes) {
    visit(node);
    if (node.type === "folder") walk(node.children, visit);
  }
}

function snapshot(node: RequestNode): string {
  return JSON.stringify(toEntry(node));
}

const requests = computed(() => {
  const list: RequestNode[] = [];
  if (workspace.value) walk(workspace.value.tree, (n) => n.type === "request" && list.push(n));
  return list;
});

const selected = computed(() => requests.value.find((n) => n.id === selectedId.value) ?? null);
const requestNames = computed(() => Object.fromEntries(requests.value.map((n) => [n.id, n.name])));

/** Opens a request picked in the tokens panel. */
function openFromTokens(id: string) {
  const node = requests.value.find((n) => n.id === id);
  if (!node) return;
  showTokens.value = false;
  select(toEntry(node));
}
/** Whether one request differs from its file, cached per request: an edit only
 * recomputes the request it touched, not every request of a big collection. */
const nodeDirty = new WeakMap<RequestNode, ComputedRef<boolean>>();
function isDirty(node: RequestNode): boolean {
  let flag = nodeDirty.get(node);
  if (!flag) {
    flag = computed(() => saved.get(node.id) !== snapshot(node));
    nodeDirty.set(node, flag);
  }
  return flag.value;
}
/** The same Set while nothing changes, so views that take it do not render again. */
let lastDirty = new Set<string>();
const dirty = computed(() => {
  const next = new Set(requests.value.filter(isDirty).map((n) => n.id));
  if (next.size === lastDirty.size && [...next].every((id) => lastDirty.has(id))) return lastDirty;
  lastDirty = next;
  return next;
});
const result = computed<Result>(() => {
  const id = selectedId.value;
  if (sending.has(id)) return { ...EMPTY, sending: true };
  return history[id]?.[historyPick[id] ?? 0]?.result ?? EMPTY;
});

const historyItems = computed(() =>
  (history[selectedId.value] ?? []).map((h) => ({
    at: h.at.toISOString(),
    label: `${h.at.toLocaleTimeString()} · ${
      h.result.response ? `${h.result.response.status} · ${h.result.response.durationMs} ms` : (h.result.error?.kind ?? "error")
    }`,
    response: h.result.response,
  })),
);

const tabs = computed(() =>
  openTabs.value
    .map((id) => requests.value.find((n) => n.id === id))
    .filter((n): n is RequestNode => !!n),
);

// ---- the user's AI: the live bridge lets it see this window (through `mcp`)
const AI_LIVE = "pulpo.aiLive";
const showAi = ref(false);
const aiLive = ref((() => {
  try {
    return localStorage.getItem(AI_LIVE) === "1";
  } catch {
    return false;
  }
})());
/** Bodies shared with the AI are cut here; `pulpo mcp` cuts them again for the AI. */
const LIVE_BODY = 200_000;

watch(
  [aiLive, () => workspace.value?.root],
  async ([on, root]) => {
    try {
      localStorage.setItem(AI_LIVE, on ? "1" : "0");
    } catch {
      /* the choice then lasts this session only */
    }
    try {
      if (on && root) {
        await backend.liveStart?.(root);
        lastLive = "";
        pushLive();
      } else {
        await backend.liveStop?.();
      }
    } catch (e) {
      problem.value = { kind: "io", message: String(e) };
      aiLive.value = false;
    }
  },
);

/** What the window shows, for the AI; null while the bridge is off. */
const liveState = computed(() => (aiLive.value ? screenState() : null));

/** What the window shows: for the live bridge and the chat. Secrets are masked in Rust. */
function screenState() {
  const ws = workspace.value;
  if (!ws) return null;
  const env = environments.value.find((e) => e.id === activeEnvId.value);
  const node = selected.value;
  const results: Record<string, unknown> = {};
  for (const id of openTabs.value) {
    const entry = history[id]?.[historyPick[id] ?? 0];
    if (!entry) continue;
    const r = entry.result;
    const response = r.response
      ? { ...r.response, bodyBase64: undefined, body: r.response.body.slice(0, LIVE_BODY) }
      : null;
    results[id] = { at: entry.at.toISOString(), response, error: r.error, tests: r.tests, logs: r.logs, scriptErrors: r.scriptErrors };
  }
  const view =
    flowView.value !== null ? "flow" : runnerFolder.value !== null ? "runner" : editingFolder.value !== null ? "folder" : node ? "request" : "none";
  return {
    workspace: ws.name,
    environment: env?.name ?? null,
    view,
    openFlow: flowView.value !== null ? { id: flowView.value, name: flows.value.find((f) => f.id === flowView.value)?.name ?? "" } : null,
    openFolder: editingFolder.value ?? runnerFolder.value,
    tabs: tabs.value.map((n) => ({ id: n.id, name: n.name, method: n.request.method, url: n.request.url, unsaved: dirty.value.has(n.id) })),
    active:
      node && view === "request"
        ? {
            id: node.id,
            name: node.name,
            folder: folderLabels.value.get(node.id) ?? "",
            unsaved: dirty.value.has(node.id),
            sending: sending.has(node.id),
            resolvedUrl: preview.value?.url ?? "",
            missingVariables: preview.value?.missing ?? [],
            request: toEntry(node),
          }
        : null,
    results,
  };
}

// ---- the chat with the user's own AI
const showChat = ref(false);
const chatPrefill = ref("");

/** The flows' ✦: the chat opens with the start of the request. */
function askFlow() {
  chatPrefill.value = "";
  showChat.value = true;
  void nextTick(() => (chatPrefill.value = t("Create a flow that ")));
}

/** The flows' ⤓: a HAR capture becomes a folder of requests and a chained flow. */
async function newFlowFromHar() {
  const ws = workspace.value;
  if (!ws || !backend.pickHarFile || !backend.flowFromHar) return;
  const path = await backend.pickHarFile();
  if (!path) return;
  try {
    const made = await backend.flowFromHar(ws.root, path);
    await afterContracts();
    openFlow(made.flow.id);
    flash(t("Flow “{0}”: {1} requests, {2} values chained", { 0: made.flow.name, 1: made.requests, 2: made.links.length }));
    if (made.warnings.length) problem.value = { kind: "io", message: made.warnings.join("\n") };
  } catch (e) {
    problem.value = { kind: "io", message: String(e) };
  }
}
/** A few lines for the AI about what is on screen (it asks app_state for the rest). */
function chatContext(): string {
  const state = screenState();
  if (!state) return "";
  const lines = [`Workspace: ${state.workspace}.`, `Environment in use: ${state.environment ?? "none"}.`];
  if (state.active) lines.push(`On screen: the request "${state.active.name}" (id ${state.active.id})${state.active.unsaved ? ", with unsaved edits" : ""}.`);
  else if (state.openFlow) lines.push(`On screen: the flow "${state.openFlow.name}" (id ${state.openFlow.id}).`);
  return lines.join("\n");
}
function openRequestById(id: string) {
  const node = requests.value.find((n) => n.id === id);
  if (node) {
    select(toEntry(node));
    pinTab(node.id);
  }
}

let lastLive = "";
let liveTimer: ReturnType<typeof setTimeout> | null = null;
function pushLive() {
  const ws = workspace.value;
  const state = liveState.value;
  if (!ws || !state || !backend.liveUpdate) return;
  const text = JSON.stringify(state);
  if (text === lastLive) return;
  lastLive = text;
  backend.liveUpdate(ws.root, state).catch(() => {
    lastLive = "";
  });
}
watch(liveState, () => {
  if (liveTimer) clearTimeout(liveTimer);
  liveTimer = setTimeout(pushLive, 400);
});

let unlistenLive: (() => void) | null = null;
onMounted(async () => {
  unlistenLive =
    (await backend.onLiveAction?.((action) => {
      if (action.action === "open_request") {
        openRequestById(action.id);
      } else if (action.action === "open_flow" && flows.value.some((f) => f.id === action.id)) {
        openFlow(action.id);
      }
    })) ?? null;
});
onBeforeUnmount(() => unlistenLive?.());

/** The temporary tab, as in Postman and VS Code: one click opens a request in it and the
 * next click replaces it. It stays open (pinned) once edited, sent or double-clicked. */
const previewTab = ref<string | null>(null);

/** The request shown gets a tab (the preview one, replaced by the next click). */
function showTab(id: string) {
  if (!id || openTabs.value.includes(id)) return;
  const index = previewTab.value ? openTabs.value.indexOf(previewTab.value) : -1;
  if (index >= 0) openTabs.value.splice(index, 1, id);
  else openTabs.value.push(id);
  previewTab.value = id;
}
watch(selectedId, showTab);

function closeShownTab() {
  const ws = workspace.value;
  if (ws && selectedId.value) closeAnyTab({ root: ws.root, id: selectedId.value, active: true });
}

function pinTab(id: string) {
  if (previewTab.value === id) previewTab.value = null;
}

// Editing a request keeps its tab.
watch(
  () => previewTab.value !== null && dirty.value.has(previewTab.value),
  (edited) => {
    if (edited) previewTab.value = null;
  },
);

watch(requests, (list) => {
  openTabs.value = openTabs.value.filter((id) => list.some((n) => n.id === id));
});

function closeTab(id: string) {
  const index = openTabs.value.indexOf(id);
  if (index < 0) return;
  openTabs.value.splice(index, 1);
  if (previewTab.value === id) previewTab.value = null;
  if (selectedId.value === id) {
    const next = openTabs.value[Math.min(index, openTabs.value.length - 1)];
    selectedId.value = next ?? "";
  }
}

function cycleTab(step: number) {
  const bar = tabBar.value;
  if (bar.length < 2) return;
  const index = bar.findIndex((t) => t.active && t.id === selectedId.value);
  goToTab(bar[(index + step + bar.length) % bar.length]);
}

// ---- tabs of every open collection (B9.13, part 2): one order for all; each collection
// keeps its own list (`openTabs` for the active one, the parked ones' saved lists)
interface TabRef {
  root: string;
  id: string;
}
const tabOrder = ref<TabRef[]>([]);

/** Brings the order in line with the active collection's tabs: a new tab takes the
 * place of one that just left (the preview tab), else goes last. */
function syncTabs() {
  const ws = workspace.value;
  if (!ws) return;
  const current = openTabs.value;
  const kept: TabRef[] = [];
  let slot = -1;
  for (const t of tabOrder.value) {
    if (!sameRoot(t.root, ws.root) || current.includes(t.id)) kept.push(t);
    else if (slot < 0) slot = kept.length;
  }
  for (const id of current) {
    if (kept.some((t) => sameRoot(t.root, ws.root) && t.id === id)) continue;
    if (slot >= 0) kept.splice(slot++, 0, { root: ws.root, id });
    else kept.push({ root: ws.root, id });
  }
  tabOrder.value = kept;
}
watch([() => [...openTabs.value], () => workspace.value?.root], syncTabs);

function findRequest(tree: TreeNode[], id: string): RequestNode | null {
  let found: RequestNode | null = null;
  walk(tree, (n) => {
    if (!found && n.type === "request" && n.id === id) found = n;
  });
  return found;
}

/** What the tab bar shows: every collection's tabs, the collection named when several are open. */
const tabBar = computed(() => {
  const ws = workspace.value;
  const out: { key: string; root: string; id: string; node: RequestNode; active: boolean; collection: string; preview: boolean; dirty: boolean }[] = [];
  for (const t of tabOrder.value) {
    if (ws && sameRoot(t.root, ws.root)) {
      const node = requests.value.find((n) => n.id === t.id);
      if (node) out.push({ key: `${ws.root}|${t.id}`, root: ws.root, id: t.id, node, active: true, collection: ws.name, preview: previewTab.value === t.id, dirty: dirty.value.has(t.id) });
      continue;
    }
    const entry = [...parked.entries()].find(([r]) => sameRoot(r, t.root));
    if (!entry) continue;
    const [root, p] = entry;
    if (!p.openTabs.includes(t.id)) continue;
    const node = findRequest(p.workspace.tree, t.id);
    if (!node) continue;
    const before = p.saved.find(([id]) => id === t.id)?.[1];
    out.push({ key: `${root}|${t.id}`, root, id: t.id, node, active: false, collection: p.workspace.name, preview: p.previewTab === t.id, dirty: before !== undefined && before !== snapshot(node) });
  }
  return out;
});
const severalOpen = computed(() => openOrder.value.length > 1);

// ---- the tabs come back when Pulpo starts again: their order, and the request in front
// in each collection
const OPEN_TABS = "pulpo.openTabs";
interface SavedTabs {
  order: TabRef[];
  selected: Record<string, string>;
}
function readSavedTabs(): SavedTabs {
  try {
    const value = JSON.parse(localStorage.getItem(OPEN_TABS) ?? "null");
    if (value && Array.isArray(value.order) && typeof value.selected === "object") return value as SavedTabs;
  } catch {
    /* nothing saved */
  }
  return { order: [], selected: {} };
}
let tabsTimer: ReturnType<typeof setTimeout> | undefined;
/** Off while the collections open at start, so the half-restored state is not saved. */
let restoringTabs = false;
function saveTabs() {
  if (restoringTabs || !backend.persistent || SECONDARY) return;
  clearTimeout(tabsTimer);
  tabsTimer = setTimeout(() => {
    const selected: Record<string, string> = {};
    if (workspace.value && selectedId.value) selected[workspace.value.root] = selectedId.value;
    for (const [root, p] of parked) if (p.selectedId) selected[root] = p.selectedId;
    try {
      localStorage.setItem(OPEN_TABS, JSON.stringify({ order: tabOrder.value, selected }));
    } catch {
      /* only this session */
    }
  }, 300);
}
watch([tabOrder, selectedId], saveTabs);

/** A tab: of the active collection, or of another one, which becomes the active one. */
function goToTab(t: { root: string; id: string; active: boolean }) {
  if (!t.active) activate(t.root);
  editingFolder.value = null;
  flowView.value = null;
  runnerFolder.value = null;
  selectedId.value = t.id;
  folderId.value = t.id.includes("/") ? t.id.slice(0, t.id.lastIndexOf("/")) : "";
}

function pinAnyTab(t: { root: string; id: string; active: boolean }) {
  if (t.active) return pinTab(t.id);
  const p = [...parked.entries()].find(([r]) => sameRoot(r, t.root))?.[1];
  if (p && p.previewTab === t.id) {
    p.previewTab = null;
    tabOrder.value = [...tabOrder.value];
  }
}

/** Closes a tab of any collection; when the active collection runs out of tabs, the
 * neighbour tab (maybe of another collection) is shown. */
function closeAnyTab(t: { root: string; id: string; active: boolean }) {
  const bar = tabBar.value;
  const at = bar.findIndex((b) => sameRoot(b.root, t.root) && b.id === t.id);
  if (!t.active) {
    const p = [...parked.entries()].find(([r]) => sameRoot(r, t.root))?.[1];
    if (p) {
      p.openTabs = p.openTabs.filter((id) => id !== t.id);
      if (p.previewTab === t.id) p.previewTab = null;
      if (p.selectedId === t.id) p.selectedId = p.openTabs[0] ?? "";
    }
    tabOrder.value = tabOrder.value.filter((o) => !(sameRoot(o.root, t.root) && o.id === t.id));
    return;
  }
  const wasShown = selectedId.value === t.id;
  closeTab(t.id);
  tabOrder.value = tabOrder.value.filter((o) => !(sameRoot(o.root, t.root) && o.id === t.id));
  if (wasShown && !openTabs.value.length) {
    const rest = bar.filter((b) => !(sameRoot(b.root, t.root) && b.id === t.id));
    const next = rest[Math.min(at, rest.length - 1)];
    if (next && !next.active) goToTab(next);
  }
}

const folderName = computed(() => {
  const id = selectedId.value;
  let name = workspace.value?.name ?? "";
  if (workspace.value) {
    walk(workspace.value.tree, (n) => {
      if (n.type === "folder" && id.startsWith(`${n.id}/`)) name = n.name;
    });
  }
  return name;
});

function adopt(ws: Workspace) {
  workspace.value = ws;
  saved.clear();
  walk(ws.tree, (n) => n.type === "request" && saved.set(n.id, snapshot(n)));
  openTabs.value = [];
  selectedId.value = requests.value[0]?.id ?? "";
  folderId.value = "";
  problem.value = null;
  secretsOffer.value = null;
  void loadEnvironments().then(lookForSecrets);
}

// ---- secrets left under another folder of this collection (moved, copied)
const secretsOffer = ref<{ from: string; names: string[] } | null>(null);
async function lookForSecrets() {
  const root = workspace.value?.root;
  if (!root || !backend.secretsElsewhere || !environments.value.some((e) => e.variables.some((v) => v.secret && !v.hasValue))) return;
  try {
    const found = await backend.secretsElsewhere(root, recentRoots().filter((r) => r !== root));
    if (workspace.value?.root === root) secretsOffer.value = found;
  } catch {
    /* nothing to offer */
  }
}
async function copySecrets(from: string) {
  const root = workspace.value?.root;
  if (!root || !backend.secretsCopy) return;
  try {
    const names = await backend.secretsCopy(root, from);
    secretsOffer.value = null;
    flash(t(names.length === 1 ? "1 secret copied." : "{0} secrets copied.", { 0: names.length }));
    await loadEnvironments();
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}
async function pickSecretsFolder() {
  const from = await backend.pickFolder();
  if (from) await copySecrets(from);
}

// ---- several collections in one window (B9.13): the ones not in use wait "parked",
// with their tree, tabs, unsaved changes and responses; the environment, flows, Git and
// AI follow the active one by themselves.
const OPEN_ROOTS = "pulpo.openWorkspaces";
interface Parked {
  workspace: Workspace;
  saved: [string, string][];
  selectedId: string;
  folderId: string;
  openTabs: string[];
  previewTab: string | null;
  history: Record<string, HistoryEntry[]>;
  historyPick: Record<string, number>;
  editingFolder: string | null;
  runnerFolder: string | null;
  flowView: string | null;
}
const parked = shallowReactive(new Map<string, Parked>());
/** Open collections, in the order they were opened (the active one included). */
const openOrder = ref<string[]>([]);
const sameRoot = (a: string, b: string) => a.replace(/\\/g, "/").toLowerCase() === b.replace(/\\/g, "/").toLowerCase();

function clearRecord(record: Record<string, unknown>) {
  for (const key of Object.keys(record)) delete record[key];
}

function park() {
  const ws = workspace.value;
  if (!ws) return;
  parked.set(ws.root, {
    workspace: ws,
    saved: [...saved],
    selectedId: selectedId.value,
    folderId: folderId.value,
    openTabs: [...openTabs.value],
    previewTab: previewTab.value,
    history: { ...history },
    historyPick: { ...historyPick },
    editingFolder: editingFolder.value,
    runnerFolder: runnerFolder.value,
    flowView: flowView.value,
  });
}

function unpark(root: string): boolean {
  const p = parked.get(root);
  if (!p) return false;
  parked.delete(root);
  workspace.value = p.workspace;
  saved.clear();
  for (const [id, snap] of p.saved) saved.set(id, snap);
  clearRecord(history);
  Object.assign(history, p.history);
  clearRecord(historyPick);
  Object.assign(historyPick, p.historyPick);
  openTabs.value = p.openTabs;
  previewTab.value = p.previewTab;
  selectedId.value = p.selectedId;
  folderId.value = p.folderId;
  editingFolder.value = p.editingFolder;
  runnerFolder.value = p.runnerFolder;
  flowView.value = p.flowView;
  problem.value = null;
  secretsOffer.value = null;
  void loadEnvironments().then(lookForSecrets);
  return true;
}

function saveOpen() {
  if (SECONDARY) return;
  try {
    localStorage.setItem(OPEN_ROOTS, JSON.stringify(openOrder.value));
  } catch {
    /* only this session then */
  }
}

/** Makes an open collection the active one. */
function activate(root: string) {
  if (workspace.value && sameRoot(workspace.value.root, root)) return;
  const key = [...parked.keys()].find((r) => sameRoot(r, root));
  if (!key) return;
  park();
  unpark(key);
  rememberRoot(key);
}

/** Opens a collection next to the ones already open (or goes to it if it is open). */
async function openRoot(root: string) {
  if (workspace.value && sameRoot(workspace.value.root, root)) return;
  if ([...parked.keys()].some((r) => sameRoot(r, root))) {
    activate(root);
    return;
  }
  try {
    const ws = await backend.open(root);
    park();
    adopt(ws);
    if (!openOrder.value.some((r) => sameRoot(r, ws.root))) openOrder.value = [...openOrder.value, ws.root];
    saveOpen();
    rememberRoot(root);
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

/** Unsaved requests of an open collection. */
function unsavedIn(root: string): number {
  if (workspace.value && sameRoot(workspace.value.root, root)) return dirty.value.size;
  const p = [...parked.entries()].find(([r]) => sameRoot(r, root))?.[1];
  if (!p) return 0;
  const before = new Map(p.saved);
  let count = 0;
  walk(p.workspace.tree, (n) => n.type === "request" && before.get(n.id) !== snapshot(n) && count++);
  return count;
}

/** Closing a collection with unsaved changes asks for a second click. */
const closingRoot = ref<string | null>(null);
function closeCollection(root: string) {
  const unsaved = unsavedIn(root);
  if (unsaved && closingRoot.value !== root) {
    closingRoot.value = root;
    flash(t(unsaved === 1 ? "1 unsaved request: press ✕ again to close without saving." : "{0} unsaved requests: press ✕ again to close without saving.", { 0: unsaved }));
    setTimeout(() => closingRoot.value === root && (closingRoot.value = null), 4000);
    return;
  }
  closingRoot.value = null;
  const index = openOrder.value.findIndex((r) => sameRoot(r, root));
  openOrder.value = openOrder.value.filter((r) => !sameRoot(r, root));
  tabOrder.value = tabOrder.value.filter((t) => !sameRoot(t.root, root));
  saveOpen();
  const key = [...parked.keys()].find((r) => sameRoot(r, root));
  if (key) {
    parked.delete(key);
    return;
  }
  // The active one: the next open collection takes its place.
  const next = openOrder.value[Math.min(Math.max(index, 0), openOrder.value.length - 1)];
  if (next && unpark([...parked.keys()].find((r) => sameRoot(r, next)) ?? next)) {
    rememberRoot(next);
    return;
  }
  workspace.value = null;
  openTabs.value = [];
  selectedId.value = "";
  folderId.value = "";
  saved.clear();
  clearRecord(history);
  clearRecord(historyPick);
  environments.value = [];
  try {
    if (!SECONDARY) localStorage.removeItem(LAST_ROOT);
  } catch {
    /* nothing to forget */
  }
}

/** For the sidebar: every open collection, the active one first in its place. */
const openCollections = computed(() =>
  openOrder.value
    .map((root) => {
      if (workspace.value && sameRoot(workspace.value.root, root))
        return { root: workspace.value.root, name: workspace.value.name, tree: workspace.value.tree, active: true };
      const p = [...parked.entries()].find(([r]) => sameRoot(r, root))?.[1];
      return p ? { root: p.workspace.root, name: p.workspace.name, tree: p.workspace.tree, active: false } : null;
    })
    .filter((c): c is { root: string; name: string; tree: TreeNode[]; active: boolean } => !!c),
);

/** A request clicked in a collection that is not the active one. */
function selectIn(root: string, entry: RequestEntry) {
  activate(root);
  void nextTick(() => select(entry));
}

/** Opens at start the collections that were open, the last used one active. */
async function reopenCollections(last: string | null) {
  restoringTabs = true;
  const savedTabs = readSavedTabs();
  const tabsOf = (root: string, tree: TreeNode[]) =>
    savedTabs.order.filter((t) => sameRoot(t.root, root) && findRequest(tree, t.id)).map((t) => t.id);
  const selectedOf = (root: string, tabs: string[]) => {
    const key = Object.keys(savedTabs.selected).find((r) => sameRoot(r, root));
    const id = key ? savedTabs.selected[key] : "";
    return tabs.includes(id) ? id : (tabs[0] ?? "");
  };
  let list: string[] = [];
  try {
    list = JSON.parse(localStorage.getItem(OPEN_ROOTS) ?? "[]");
  } catch {
    list = [];
  }
  if (!Array.isArray(list)) list = [];
  if (last && !list.some((r) => sameRoot(r, last))) list.push(last);
  for (const root of list) {
    if (last && sameRoot(root, last)) continue;
    try {
      const ws = await backend.open(root);
      const snaps: [string, string][] = [];
      walk(ws.tree, (n) => n.type === "request" && snaps.push([n.id, snapshot(n)]));
      const tabs = tabsOf(ws.root, ws.tree);
      parked.set(ws.root, {
        workspace: ws,
        saved: snaps,
        selectedId: selectedOf(ws.root, tabs),
        folderId: "",
        openTabs: tabs,
        previewTab: null,
        history: {},
        historyPick: {},
        editingFolder: null,
        runnerFolder: null,
        flowView: null,
      });
      openOrder.value = [...openOrder.value, ws.root];
    } catch {
      /* a folder that is gone: it is not opened again */
    }
  }
  if (last) {
    // Keep the active one in its place in the list.
    const at = list.findIndex((r) => sameRoot(r, last));
    await openRoot(last);
    if (workspace.value) {
      const tabs = tabsOf(workspace.value.root, workspace.value.tree);
      if (tabs.length) {
        previewTab.value = null;
        openTabs.value = tabs;
        const id = selectedOf(workspace.value.root, tabs);
        selectedId.value = id;
        folderId.value = id.includes("/") ? id.slice(0, id.lastIndexOf("/")) : "";
      }
    }
    if (at >= 0 && workspace.value) {
      const rest = openOrder.value.filter((r) => !sameRoot(r, workspace.value!.root));
      rest.splice(Math.min(at, rest.length), 0, workspace.value.root);
      openOrder.value = rest;
    }
  }
  // The saved order of the tabs, for the collections that opened.
  const known = (t: TabRef) =>
    (workspace.value && sameRoot(t.root, workspace.value.root) && openTabs.value.includes(t.id)) ||
    [...parked.entries()].some(([r, p]) => sameRoot(r, t.root) && p.openTabs.includes(t.id));
  tabOrder.value = savedTabs.order
    .filter(known)
    .map((t) => ({ root: workspace.value && sameRoot(t.root, workspace.value.root) ? workspace.value.root : ([...parked.keys()].find((r) => sameRoot(r, t.root)) ?? t.root), id: t.id }));
  syncTabs();
  restoringTabs = false;
  saveOpen();
  saveTabs();
}

async function openFolder() {
  const root = await backend.pickFolder();
  if (root) await openRoot(root);
}

async function createWorkspace() {
  const root = await backend.pickFolder();
  if (!root) return;
  const name = root.split(/[\\/]/).filter(Boolean).pop() ?? t("My API");
  try {
    adopt(await backend.init(root, name));
    rememberRoot(root);
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

/** The folder itself if it still exists, else its nearest existing parent ("" = the root). */
function existingFolder(id: string): string {
  let current = id;
  while (current && childrenOf(current) === null) {
    current = current.includes("/") ? current.slice(0, current.lastIndexOf("/")) : "";
  }
  return current;
}

function childrenOf(id: string): TreeNode[] | null {
  if (!workspace.value) return null;
  if (!id) return workspace.value.tree;
  let found: TreeNode[] | null = null;
  walk(workspace.value.tree, (n) => {
    if (n.type === "folder" && n.id === id) found = n.children;
  });
  return found;
}

async function save(node: RequestNode | null = selected.value) {
  if (!workspace.value || !node) return;
  try {
    await backend.save(workspace.value.root, toEntry(node));
    saved.set(node.id, snapshot(node));
    problem.value = null;
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

async function newRequest(name: string) {
  if (!workspace.value) return;
  try {
    folderId.value = existingFolder(folderId.value);
    const entry = await backend.createRequest(workspace.value.root, folderId.value, name);
    const node: RequestNode = { type: "request", ...entry };
    childrenOf(folderId.value)?.push(node);
    saved.set(entry.id, snapshot(node));
    selectedId.value = entry.id;
    pinTab(entry.id);
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

/** Ctrl+V outside a text field: a curl command or a URL becomes a new request, saved. */
async function onPaste(event: ClipboardEvent) {
  const target = event.target as HTMLElement | null;
  if (target?.closest("input, textarea, select, [contenteditable], .cm-editor")) return;
  const pasted = parsePaste(event.clipboardData?.getData("text/plain") ?? "");
  if (!pasted || !workspace.value) return;
  event.preventDefault();
  await newRequest(pasted.name);
  const node = selected.value;
  if (!node || node.name !== pasted.name) return;
  applyPasted(node.request, pasted);
  await save(node);
}

async function newFolder(name: string) {
  if (!workspace.value) return;
  try {
    folderId.value = existingFolder(folderId.value);
    const id = await backend.createFolder(workspace.value.root, folderId.value, name);
    childrenOf(folderId.value)?.push({ type: "folder", id, name, children: [] });
    folderId.value = id;
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

async function deleteSelected() {
  const node = selected.value;
  if (!workspace.value || !node) return;
  if (!confirmDelete.value) {
    confirmDelete.value = true;
    setTimeout(() => (confirmDelete.value = false), 3000);
    return;
  }
  confirmDelete.value = false;
  try {
    await backend.deleteRequest(workspace.value.root, node.id);
    const parent = childrenOf(node.id.includes("/") ? node.id.slice(0, node.id.lastIndexOf("/")) : "");
    const index = parent?.findIndex((n) => n.id === node.id) ?? -1;
    if (parent && index >= 0) parent.splice(index, 1);
    saved.delete(node.id);
    selectedId.value = requests.value[0]?.id ?? "";
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

/** Runs an organize operation (rename, move, duplicate, delete), reloads the tree and
 * follows the ids that changed in tabs, selection and history. */
async function organize(run: (root: string) => Promise<Organized | void>): Promise<Organized | void> {
  const ws = workspace.value;
  if (!ws) return;
  if (dirty.value.size) {
    problem.value = {
      kind: "io",
      message: t("Save your {0} unsaved request(s) first (Ctrl+S): organizing moves files and reloads the tree.", { 0: dirty.value.size }),
    };
    return;
  }
  try {
    const result = await run(ws.root);
    const fresh = await backend.open(ws.root);
    const renamed = result?.renamed ?? [];
    const map = (id: string) => remapId(id, renamed);
    workspace.value = fresh;
    saved.clear();
    walk(fresh.tree, (n) => n.type === "request" && saved.set(n.id, snapshot(n)));
    openTabs.value = openTabs.value.map(map);
    if (previewTab.value) previewTab.value = map(previewTab.value);
    // A deleted folder is no place to create or import into.
    folderId.value = existingFolder(map(folderId.value));
    const entries = Object.entries(history);
    const picks = Object.entries(historyPick);
    for (const [id] of entries) delete history[id];
    for (const [id] of picks) delete historyPick[id];
    for (const [id, list] of entries) history[map(id)] = list;
    for (const [id, pick] of picks) historyPick[map(id)] = pick;
    const next = map(selectedId.value);
    selectedId.value = requests.value.some((n) => n.id === next)
      ? next
      : (openTabs.value.find((id) => requests.value.some((n) => n.id === id)) ?? requests.value[0]?.id ?? "");
    problem.value = null;
    return result;
  } catch (e) {
    problem.value = asCollectionError(e);
  }
}

const renameNode = (id: string, name: string) => organize((root) => backend.renameNode(root, id, name));
const moveNode = (id: string, target: string, index: number) =>
  organize((root) => backend.moveNode(root, id, target, index));

async function duplicateNode(id: string) {
  const result = await organize((root) => backend.duplicateNode(root, id));
  // Open the copy of a request right away.
  if (result && result.id.endsWith(".pulpo.yaml")) {
    selectedId.value = result.id;
    pinTab(result.id);
  }
}

function deleteNode(node: TreeNode) {
  return organize((root) =>
    node.type === "folder" ? backend.deleteFolder(root, node.id) : backend.deleteRequest(root, node.id),
  );
}

function select(entry: RequestEntry) {
  editingFolder.value = null;
  flowView.value = null;
  runnerFolder.value = null;
  selectedId.value = entry.id;
  // Same id in another collection: the watch above does not fire.
  showTab(entry.id);
  confirmDelete.value = false;
  folderId.value = entry.id.includes("/") ? entry.id.slice(0, entry.id.lastIndexOf("/")) : "";
}

function remember(id: string, result: Result) {
  const list = history[id] ?? [];
  list.unshift({ at: new Date(), result });
  history[id] = list.slice(0, HISTORY_SIZE);
  historyPick[id] = 0;
}

// ---- capturing traffic (B9.4): a proxy between an app and its API
const showCapture = ref(false);
// ---- push notifications (B5.8): a collection with a subscription listens as soon as it is
// open, and a push says so even with the panel closed.
const showPush = ref(false);
const activeEnvName = computed(() => environments.value.find((e) => e.id === activeEnvId.value)?.name ?? "");
watch(
  () => [workspace.value?.root, activeEnvId.value] as const,
  ([root, env]) => {
    if (root) void backend.pushListen?.(root, env).catch(() => undefined);
  },
  { immediate: true },
);
void backend.onPush?.((event) => {
  if (event.message && !showPush.value) flash(t("Push: {0}", { 0: event.message.title || event.message.text.slice(0, 60) }));
});
const showPlugins = ref(false);
/** The active environment's http(s) values, resolved and without secrets, to pick the API from. */
const captureTargets = computed(() => {
  const out = new Set<string>();
  for (const value of Object.values(previewVars.value)) {
    const missing = new Set<string>();
    const resolved = resolveText(value, previewVars.value, missing, true);
    const match = /^https?:\/\/[^\s/]+/i.exec(resolved);
    // Not when a variable is missing or empty (`https://cognito-idp..amazonaws.com`).
    if (match && !missing.size && !resolved.includes("{{") && !match[0].includes("..")) out.add(match[0]);
  }
  return [...out];
});
async function afterCapture(made: HarFlow) {
  showCapture.value = false;
  await afterContracts();
  openFlow(made.flow.id);
  flash(t("Flow “{0}”: {1} requests, {2} values chained", { 0: made.flow.name, 1: made.requests, 2: made.links.length }));
}

// ---- the activity bar (as in Postman): what the side panel shows, and the tools
const sideView = ref<SideView>("collections");
/** Grows after every send, so the side panel's history loads again. */
const historyTick = ref(0);
function useTool(tool: Tool) {
  if (tool === "contracts") showContracts.value = true;
  else if (tool === "mock") showMock.value = true;
  else if (tool === "capture") showCapture.value = true;
  else if (tool === "push") showPush.value = true;
  else if (tool === "plugins") showPlugins.value = true;
  else if (tool === "git") showGit.value = true;
  else if (tool === "chat") showChat.value = !showChat.value;
  else if (tool === "ai") showAi.value = true;
  else void openFolder();
}

// ---- the global history (B9.2): local, without bodies unless the person keeps them
const HISTORY_SETTINGS = "pulpo.history";
const showHistory = ref(false);
const historySettings = ref<{ on: boolean; bodies: boolean }>({ on: true, bodies: false });
try {
  Object.assign(historySettings.value, JSON.parse(localStorage.getItem(HISTORY_SETTINGS) ?? "{}"));
} catch {
  /* defaults */
}
watch(
  historySettings,
  (value) => {
    try {
      localStorage.setItem(HISTORY_SETTINGS, JSON.stringify(value));
    } catch {
      /* this session only */
    }
  },
  { deep: true },
);

/** Keeps a send in the history; never fails the send. */
function recordSend(node: RequestNode, result: Result, dataset: string) {
  const ws = workspace.value;
  if (!ws || !historySettings.value.on || !backend.historyAdd) return;
  const response = result.response;
  const keep = historySettings.value.bodies;
  const entry: SentEntry = {
    at: new Date().toISOString(),
    requestId: node.id,
    name: node.name,
    method: node.request.method,
    url: node.request.url,
    environment: environments.value.find((e) => e.id === activeEnvId.value)?.name ?? "",
    dataset: dataset || undefined,
    status: response?.status,
    error: result.error ? (result.error.message ?? result.error.kind) : undefined,
    durationMs: response?.durationMs,
    sizeBytes: response?.sizeBytes,
    testsPassed: result.tests.filter((t) => t.passed).length,
    testsFailed: result.tests.filter((t) => !t.passed).length,
    requestBody: keep ? (node.request.body ?? undefined) : undefined,
    responseBody: keep && response?.bodyIsText ? response.body : undefined,
  };
  backend
    .historyAdd(ws.root, entry)
    .then(() => historyTick.value++)
    .catch(() => {});
}

/** Request id → data set picked next to Send (in memory, per request). */
const sendWith = reactive<Record<string, string>>({});

async function send() {
  const node = selected.value;
  if (!node || sending.has(node.id)) return;
  // Live protocols (WebSocket, SSE, Socket.IO, MQTT) connect from their panel, not Send.
  const live =
    ["websocket", "sse", "socketio", "mqtt"].includes(node.protocol) ||
    isWebSocketUrl(node.request.url) ||
    isEventStream(node.request) ||
    !!node.request.socketio ||
    isMqtt(node.request);
  if (live) return;
  // Sending a request keeps its tab.
  pinTab(node.id);
  sending.add(node.id);
  try {
    // A data set picked next to Send: for this send only (flows keep their own choice).
    const dataset = sendWith[node.id] && (node.datasets ?? []).some((d) => d.name === sendWith[node.id]) ? sendWith[node.id] : "";
    const options = dataset ? ({ dataset } as RunOptions) : undefined;
    const report = await backend.run(workspace.value!.root, toEntry(node), activeEnvId.value || undefined, options);
    remember(node.id, { ...report, sending: false });
    recordSend(node, { ...report, sending: false }, dataset);
    // Scripts may have set values ({{token}} after a login, for instance).
    void loadLocalValues();
  } catch (e) {
    remember(node.id, { ...EMPTY, error: asSendError(e) });
    recordSend(node, { ...EMPTY, error: asSendError(e) }, "");
  } finally {
    sending.delete(node.id);
  }
}

// ---- the response below the request or next to it, with a divider to drag (B9.3)
const LAYOUT = "pulpo.layout";
const SPLIT = "pulpo.split";
const layout = ref<"stack" | "side">(localStorage.getItem(LAYOUT) === "side" ? "side" : "stack");
const split = ref(Math.min(75, Math.max(25, Number(localStorage.getItem(SPLIT)) || 50)));
const workEl = ref<HTMLElement | null>(null);
function toggleLayout() {
  layout.value = layout.value === "side" ? "stack" : "side";
  try {
    localStorage.setItem(LAYOUT, layout.value);
  } catch {
    /* only this session */
  }
}
function keepSplit(value: number) {
  split.value = Math.round(value);
  try {
    localStorage.setItem(SPLIT, String(split.value));
  } catch {
    /* only this session */
  }
}
function startSplit(event: PointerEvent) {
  const box = workEl.value?.getBoundingClientRect();
  if (!box) return;
  const move = (e: PointerEvent) => {
    split.value = Math.min(75, Math.max(25, ((e.clientX - box.left) / box.width) * 100));
  };
  const up = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    document.body.classList.remove("dragging-split");
    keepSplit(split.value);
  };
  document.body.classList.add("dragging-split");
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  event.preventDefault();
}

/** Another window on this collection (and request): it reads the files, so unsaved edits stay here. */
async function openInWindow(id: string | null) {
  if (!workspace.value || !backend.openWindow) return;
  try {
    await backend.openWindow(workspace.value.root, id, workspace.value.name);
    if (id && dirty.value.has(id)) flash(t("Opened in a new window, without the unsaved changes of this one"));
  } catch (e) {
    flash(String(e));
  }
}

const SHORTCUTS: [string, string][] = [
  ["Ctrl+Enter", "Send the request"],
  ["Ctrl+S", "Save the request"],
  ["Ctrl+P", "Command palette: requests, flows, environments and actions (> for actions)"],
  ["Ctrl+K", "Search requests"],
  ["Ctrl+W", "Close the tab"],
  ["Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab"],
  ["Ctrl+V", "Paste a curl or a URL: new request (in the URL bar: fills this one)"],
  ["Ctrl+Shift+L", "Response next to the request / below it"],
  ["Ctrl+/", "Show these shortcuts"],
  ["Esc", "Close dialogs"],
];

function onKey(event: KeyboardEvent) {
  if (event.key === "Escape") {
    showShortcuts.value = false;
    return;
  }
  // The code editor handles Ctrl+Enter and Ctrl+S itself and marks the event as handled.
  if (event.defaultPrevented || !(event.ctrlKey || event.metaKey)) return;
  const key = event.key.toLowerCase();
  if (key === "enter") {
    event.preventDefault();
    if (editingFolder.value === null && runnerFolder.value === null) void send();
  } else if (key === "s") {
    event.preventDefault();
    if (editingFolder.value !== null) void folderEditor.value?.save();
    else void save();
  } else if (key === "p") {
    event.preventDefault();
    showPalette.value = !showPalette.value;
  } else if (key === "k") {
    event.preventDefault();
    sidebar.value?.focusSearch();
  } else if (key === "w") {
    event.preventDefault();
    closeShownTab();
  } else if (key === "tab") {
    event.preventDefault();
    cycleTab(event.shiftKey ? -1 : 1);
  } else if (key === "/") {
    event.preventDefault();
    showShortcuts.value = !showShortcuts.value;
  } else if (key === "l" && event.shiftKey && !event.altKey) {
    event.preventDefault();
    toggleLayout();
  }
}

onMounted(async () => {
  window.addEventListener("keydown", onKey);
  window.addEventListener("paste", onPaste);
  info.value = await coreInfo();
  void backend.licenseState?.().then(onLicense, () => {});
  if (SECONDARY) {
    await openRoot(startup.get("ws") ?? "");
    const request = startup.get("req");
    if (request) await nextTick(() => openRequestById(request));
    return;
  }
  const last = backend.persistent ? localStorage.getItem(LAST_ROOT) : "memory";
  if (backend.persistent) await reopenCollections(last);
  else if (last) await openRoot(last);
  void backend.onLinks?.((links) => {
    const last = links[links.length - 1];
    if (last) void followLink(last);
  });
});

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onKey);
  window.removeEventListener("paste", onPaste);
});
</script>

<template>
  <div class="layout">
    <ActivityBar
      :view="sideView"
      :persistent="backend.persistent"
      :drift-count="driftCount"
      :ai-live="aiLive"
      :chat-open="showChat"
      @view="sideView = $event"
      @tool="useTool"
    />
    <aside v-if="sideView !== 'collections'" class="side-panel">
      <EnvironmentsSide
        v-if="sideView === 'environments'"
        :environments="environments"
        :active-id="activeEnvId"
        @select="activeEnvId = $event"
        @edit="showEnvironments = true"
        @create="createEnvironment"
      />
      <HistorySide
        v-else-if="sideView === 'history' && workspace"
        :root="workspace.root"
        :tick="historyTick"
        :known="requestNames"
        @open="openRequestById"
        @all="showHistory = true"
      />
    </aside>
    <Sidebar
      v-show="sideView === 'collections'"
      ref="sidebar"
      :workspace="workspace"
      :collections="openCollections"
      :closing-root="closingRoot"
      :selected-id="selectedId"
      :folder-id="folderId"
      :dirty="dirty"
      :persistent="backend.persistent"
      @select="select"
      @select-in="selectIn"
      @activate="activate"
      @close-collection="closeCollection"
      @folder="folderId = $event"
      @open="openFolder"
      @new-request="newRequest"
      @new-folder="newFolder"
      @import="showImport = true"
      @export="exporting = $event"
      @git="showGit = true"
      :drift-count="driftCount"
      @contracts="showContracts = true"
      @mock="showMock = true"
      :ai-live="aiLive"
      @ai="showAi = true"
      @chat="showChat = !showChat"
      @history="showHistory = true"
      @capture="showCapture = true"
      @plugins="showPlugins = true"
      :flows="flows"
      :open-flow-id="flowView"
      @open-flow="openFlow"
      @new-flow="newFlow"
      @flow-from-har="newFlowFromHar"
      @ask-flow="askFlow"
      @add-to-flow="(id) => { addingToFlow = id; newFlowForStep = ''; }"
      @chain-folder="startChain"
      @rename="renameNode"
      @duplicate="duplicateNode"
      @delete="deleteNode"
      @move="moveNode"
      @edit-folder="editingFolder = $event"
      @copy-curl="copyCurl"
      @copy-link="copyLink"
      @link="followLink"
      @add-example="addExample"
      @run-folder="openRunner"
    />

    <main v-if="workspace && flowView !== null" class="folder-main">
      <FlowView
        :key="`${flowView}-${flowKey}`"
        :root="workspace.root"
        :flow-id="flowView"
        :environment-id="activeEnvId"
        :environment-name="environments.find((e) => e.id === activeEnvId)?.name ?? ''"
        @close="flowView = null"
        @open="openRequestFromFlow"
        @changed="loadFlows"
        @deleted="flowView = null; loadFlows()"
      />
    </main>

    <main v-if="workspace && runnerFolder !== null && editingFolder === null && flowView === null" class="folder-main">
      <RunnerPanel
        :key="runnerFolder"
        :workspace="workspace"
        :folder-id="runnerFolder"
        :environments="environments"
        :environment-id="activeEnvId"
        @close="runnerFolder = null"
        @open="openFromRunner"
      />
    </main>

    <main v-if="workspace && editingFolder !== null && flowView === null" class="folder-main">
      <p v-if="problem" class="problem">{{ problem.message }}</p>
      <FolderEditor
        ref="folderEditor"
        :key="editingFolder"
        :workspace="workspace"
        :folder-id="editingFolder"
        :environment-id="activeEnvId"
        @close="editingFolder = null"
        @saved="onFolderSaved"
      />
    </main>

    <main v-if="workspace && selected && editingFolder === null && runnerFolder === null && flowView === null" class="has-rail">
      <nav class="tabbar">
        <div class="tabs-scroll">
        <button
          v-for="t in tabBar"
          :key="t.key"
          class="tab"
          :class="{ on: t.active && t.id === selectedId, preview: t.preview, other: !t.active }"
          :title="(severalOpen ? `${t.collection} · ` : '') + (t.preview ? `${t.id} · preview: double-click to keep it open` : t.id)"
          @click="goToTab(t)"
          @dblclick="pinAnyTab(t)"
          @mousedown.middle.prevent
          @mouseup.middle.prevent="closeAnyTab(t)"
        >
          <span v-if="severalOpen" class="tab-col">{{ t.collection }}</span>
          <span class="badge" :class="`m-${t.node.request.method.toLowerCase()}`">{{
            isMqtt(t.node.request) ? "MQTT" : t.node.request.socketio ? "SIO" : isWebSocketUrl(t.node.request.url) ? "WS" : /^\s*grpcs?:\/\//i.test(t.node.request.url) ? "gRPC" : isEventStream(t.node.request) ? "SSE" : t.node.request.soap ? "SOAP" : t.node.request.graphql ? "GQL" : t.node.protocol === "http" ? t.node.request.method : t.node.protocol.toUpperCase().slice(0, 4)
          }}</span>
          <span class="tab-name">{{ t.node.name }}</span>
          <span v-if="t.dirty" class="dirty" :title="$t('Unsaved changes')"></span>
          <span class="close" :title="$t('Close (Ctrl+W)')" @click.stop="closeAnyTab(t)">✕</span>
        </button>
        </div>
        <div class="bar-right">
          <label class="env-pill" :title="$t('Environment used to resolve variables')">
            <select v-model="activeEnvId" :aria-label="$t('Environment used to resolve variables')">
              <option value="">{{ $t("No environment") }}</option>
              <option v-for="env in environments" :key="env.id" :value="env.id">{{ env.name }}</option>
            </select>
          </label>
          <MenuButton :title="$t('Settings')">
            <template #button>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3a1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5a1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8a1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1a1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5a1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" /></svg>
            </template>
            <template #default="{ close }">
              <label class="menu-row">
                {{ $t("Language") }}
                <select :value="locale" @change="setLocale(($event.target as HTMLSelectElement).value as Locale)">
                  <option v-for="l in LOCALES" :key="l.code" :value="l.code">{{ l.name }}</option>
                </select>
              </label>
              <button class="menu-item" @click="theme = theme === 'dark' ? 'light' : 'dark'">
                <span>{{ theme === "dark" ? "☀" : "☾" }}</span>
                {{ $t(theme === "dark" ? "Switch to light theme" : "Switch to dark theme") }}
              </button>
              <span class="menu-sep"></span>
              <button class="menu-item" @click="close(); showShortcuts = true">
                <span>⌨</span> {{ $t("Keyboard shortcuts") }} <kbd>Ctrl+/</kbd>
              </button>
              <button v-if="backend.persistent" class="menu-item" @click="close(); showGitAccounts = true"><span>⑂</span> {{ $t("Git accounts") }}</button>
              <button class="menu-item" @click="close(); showAbout = true"><span>ⓘ</span> {{ $t("About Pulpo") }}</button>
            </template>
          </MenuButton>
        </div>
      </nav>

      <header class="topbar">
        <div class="crumbs">
          <span class="muted">{{ folderName }}</span>
          <span class="muted">/</span>
          <input v-model="selected.name" class="title" spellcheck="false" />
          <button
            v-if="flowUsage[selected.id]?.length"
            class="ghost small flows-chip"
            :title="`Used in: ${flowUsage[selected.id].join(', ')}`"
            @click="openFlowOf(selected.id)"
          >
            {{ $t(flowUsage[selected.id].length > 1 ? "⇢ In {0} flows" : "⇢ In 1 flow", { 0: flowUsage[selected.id].length }) }}
          </button>
        </div>
        <div class="actions">
          <select
            v-if="selected.datasets?.length"
            class="env dataset-pick"
            :value="sendWith[selected.id] ?? ''"
            :title="$t('Data set to send this request with')"
            @change="sendWith[selected.id] = ($event.target as HTMLSelectElement).value"
          >
            <option value="">{{ $t("— the request's values —") }}</option>
            <option v-for="d in selected.datasets" :key="d.name" :value="d.name">◆ {{ d.description ? `${d.name} · ${d.description}` : d.name }}</option>
          </select>
          <span v-if="notice" class="notice" role="status">{{ notice }}</span>
          <div class="save-group" :class="{ pending: dirty.has(selected.id) }">
            <button class="save-btn" :disabled="!dirty.has(selected.id)" :title="$t('Ctrl+S')" @click="save()">
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 3h11l3 3v15H5zM8 3v5h7V3M8 21v-7h8v7" /></svg>
              {{ dirty.has(selected.id) ? $t("Save") : $t("Saved") }}
            </button>
            <MenuButton class="save-more" :title="$t('More ways to save')">
              <template #button>
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 10l5 5l5-5" /></svg>
              </template>
              <template #default="{ close }">
                <button class="menu-item" :disabled="!dirty.has(selected.id)" @click="close(); save()">
                  {{ $t("Save") }} <kbd>Ctrl+S</kbd>
                </button>
                <button class="menu-item" @click="close(); duplicateNode(selected.id)">{{ $t("Save a copy") }}</button>
              </template>
            </MenuButton>
          </div>
          <MenuButton :title="$t('More')">
            <template #button>
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12h.01M12 12h.01M19 12h.01" style="stroke-width: 3" /></svg>
            </template>
            <template #default="{ close }">
              <button class="menu-item" @click="close(); copyLink(selected.id)">{{ $t("Copy link (pulpo://)") }}</button>
              <button v-if="backend.openWindow" class="menu-item" @click="close(); openInWindow(selected.id)">{{ $t("Open in a new window") }}</button>
              <button class="menu-item" @click="close(); duplicateNode(selected.id)">{{ $t("Duplicate") }}</button>
              <span class="menu-sep"></span>
              <button class="menu-item danger" @click="confirmDelete ? (close(), deleteSelected()) : deleteSelected()">
                {{ confirmDelete ? $t("Click again to delete") : $t("Delete") }}
              </button>
            </template>
          </MenuButton>
        </div>
      </header>

      <p v-if="problem" class="problem">{{ problem.message }}</p>
      <div v-if="secretsOffer" class="secrets-offer" role="status">
        <span>
          {{ $t(secretsOffer.names.length === 1 ? "This collection lacks 1 secret that is kept for another folder of it:" : "This collection lacks {0} secrets that are kept for another folder of it:", { 0: secretsOffer.names.length }) }}
          <code>{{ secretsOffer.from }}</code>
        </span>
        <span class="grow"></span>
        <button class="primary small" @click="copySecrets(secretsOffer.from)">{{ $t("Copy them") }}</button>
        <button class="ghost small" @click="secretsOffer = null">{{ $t("Not now") }}</button>
      </div>

      <div
        ref="workEl"
        class="work"
        :class="layout"
        :style="layout === 'side' ? { gridTemplateColumns: `minmax(0, ${split}fr) 9px minmax(0, ${100 - split}fr)` } : undefined"
      >
      <div class="pane">
      <RequestEditor
        ref="requestEditor"
        :key="selected.id"
        :request="selected.request"
        v-model:datasets="selected.datasets"
        :scripts="selected.scripts"
        :sending="result.sending"
        :supported="['http', 'graphql', 'websocket', 'sse', 'grpc', 'soap', 'socketio', 'mqtt'].includes(selected.protocol) || isWebSocketUrl(selected.request.url) || isMqtt(selected.request)"
        :preview="preview"
        :inherited-auth="selectedInheritedAuth"
        :inherited-settings="selectedInheritedSettings"
        :inherited-headers="selectedInheritedHeaders"
        :request-id="selected.id"
        :version="info?.version ?? ''"
        :environment-name="environments.find((e) => e.id === activeEnvId)?.name ?? ''"
        :root="workspace?.root ?? ''"
        :environment-id="activeEnvId"
        @send="send"
        @save="save()"
        @cookies="showCookies = true"
      />
      </div>
      <div
        v-if="layout === 'side'"
        class="divider"
        role="separator"
        aria-orientation="vertical"
        :title="$t('Drag to resize · double-click: half and half')"
        @pointerdown="startSplit"
        @dblclick="keepSplit(50)"
      ></div>
      <div class="pane">

      <MqttPanel
        v-if="isMqtt(selected.request)"
        :key="`mqtt-${selected.id}`"
        :request="selected.request"
        :scripts="selected.scripts"
        :request-id="selected.id"
        :name="selected.name"
        :root="workspace?.root ?? ''"
        :environment-id="activeEnvId"
      />

      <WebSocketPanel
        v-else-if="isWebSocketUrl(selected.request.url) || selected.request.socketio"
        :key="`ws-${selected.id}-${!!selected.request.socketio}`"
        :request="selected.request"
        :scripts="selected.scripts"
        :request-id="selected.id"
        :name="selected.name"
        :root="workspace?.root ?? ''"
        :environment-id="activeEnvId"
      />

      <SsePanel
        v-else-if="isEventStream(selected.request)"
        :key="`sse-${selected.id}`"
        :request="selected.request"
        :scripts="selected.scripts"
        :request-id="selected.id"
        :name="selected.name"
        :root="workspace?.root ?? ''"
        :environment-id="activeEnvId"
      />

      <ResponseViewer
        v-else
        :response="result.response"
        :error="result.error"
        :sending="result.sending"
        :tests="result.tests"
        :logs="result.logs"
        :script-errors="result.scriptErrors"
        :history="historyItems"
        :history-index="historyPick[selectedId] ?? 0"
        :url="preview?.url ?? selected.request.url"
        @pick="historyPick[selectedId] = $event"
        @add-test="addTest"
        @save-example="saveExample"
      />
      </div>
      </div>

      <footer class="statusbar">
        <button class="link-plain" :title="$t('About Pulpo')" @click="showAbout = true">
          {{ $t("Pulpo {0} · by {1}", { 0: info?.version ?? "…", 1: AUTHOR }) }}
        </button>
        <span v-if="licensedTo" class="muted">{{ $t("Licensed to {0}", { 0: licensedTo }) }}</span>
        <span class="muted">{{ selected.id }}</span>
      </footer>
    </main>
    <aside v-if="workspace && selected && editingFolder === null && runnerFolder === null && flowView === null" class="right-rail">
      <button class="icon-btn" :title="$t('Environment variables at a glance')" @click="showEnvironments = true">
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2.5 12s3.5-6.5 9.5-6.5s9.5 6.5 9.5 6.5s-3.5 6.5-9.5 6.5S2.5 12 2.5 12zM12 9.2a2.8 2.8 0 1 0 0 5.6a2.8 2.8 0 1 0 0-5.6" /></svg>
      </button>
      <span class="rail-rule"></span>
      <button class="icon-btn" :title="$t('Show as code: curl, fetch, Python, Java, Go, C#…')" @click="showCode = true">
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8.5 6.5 3 12l5.5 5.5M15.5 6.5 21 12l-5.5 5.5" /></svg>
      </button>
      <button
        class="icon-btn"
        :class="{ on: layout === 'side' }"
        :title="layout === 'side' ? $t('Response below the request (Ctrl+Shift+L)') : $t('Response next to the request (Ctrl+Shift+L)')"
        :aria-pressed="layout === 'side'"
        @click="toggleLayout"
      >
        <svg v-if="layout === 'side'" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 4h16v16H4zM4 12h16" /></svg>
        <svg v-else viewBox="0 0 24 24" aria-hidden="true"><path d="M4 4h16v16H4zM12 4v16" /></svg>
      </button>
      <button class="icon-btn" :title="$t('Cookies of this environment')" @click="showCookies = true">
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3a9 9 0 1 0 9 9a3 3 0 0 1-3.5-3.5A3 3 0 0 1 14 5a2 2 0 0 1-2-2zM8.5 10h.01M14 14.5h.01M9 15.5h.01M16.5 11h.01" /></svg>
      </button>
      <button class="icon-btn" :title="$t('OAuth 2.0 tokens of this environment')" @click="showTokens = true">
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8 11a4 4 0 1 0 0 8a4 4 0 1 0 0-8M10.8 12.2 20 3M17 6l2.5 2.5M14.5 8.5l2 2" /></svg>
      </button>
      <MenuButton :title="$t('Request details')">
        <template #button>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M12 11v5M12 8h.01" /></svg>
        </template>
        <template #default="{ close }">
          <span class="menu-row">{{ $t("Request details") }}</span>
          <span class="menu-row mono">{{ selected.id }}</span>
          <span class="menu-sep"></span>
          <button class="menu-item" @click="close(); copyLink(selected.id)">{{ $t("Copy link (pulpo://)") }}</button>
        </template>
      </MenuButton>
    </aside>

    <UpdateNotice ref="updates" />
    <CommandPalette
      v-if="showPalette"
      :items="paletteItems"
      :placeholder="$t('Go to a request, flow or environment, or type > for actions')"
      :empty="$t('Nothing matches')"
      @close="showPalette = false"
    />

    <div v-if="showAbout" class="backdrop" @click.self="showAbout = false" @keydown.esc="showAbout = false">
      <section class="card about" role="dialog" :aria-label="$t('About Pulpo')">
        <h2>{{ $t("Pulpo") }} <span class="muted small">{{ info?.version ?? "" }}</span></h2>
        <p>{{ $t("The API client that follows your code. Free and open source.") }}</p>
        <p>
          {{ $t("Made by") }} <button class="link" @click="openLink(AUTHOR_URL)">{{ AUTHOR }}</button>
        </p>
        <AboutExtras :version="info?.version ?? ''" :os="info?.os" :arch="info?.arch" :updates="updates" @open="openLink" @license="onLicense" />
        <p class="muted small">
          {{ $t("MIT or Apache-2.0 ·") }} <button class="link" @click="openLink(REPO_URL)">{{ $t("Source code") }}</button>
        </p>
        <label class="about-lang">
          {{ $t("Language") }}
          <select :value="locale" @change="setLocale(($event.target as HTMLSelectElement).value as Locale)">
            <option v-for="l in LOCALES" :key="l.code" :value="l.code">{{ l.name }}</option>
          </select>
        </label>
        <footer><button class="primary" @click="showAbout = false">{{ $t("Close") }}</button></footer>
      </section>
    </div>

    <div v-if="showShortcuts" class="backdrop" @click.self="showShortcuts = false">
      <section class="card shortcuts" role="dialog" :aria-label="$t('Keyboard shortcuts')">
        <h2>{{ $t("Keyboard shortcuts") }}</h2>
        <dl>
          <template v-for="[keys, action] in SHORTCUTS" :key="keys">
            <dt><kbd>{{ keys }}</kbd></dt>
            <dd>{{ $t(action) }}</dd>
          </template>
        </dl>
      </section>
    </div>

    <EnvironmentPanel
      v-if="showEnvironments && workspace"
      :environments="environments"
      :active-id="activeEnvId"
      :persistent="backend.persistent"
      @close="showEnvironments = false"
      @save="saveEnvironment"
      @create="createEnvironment"
      @remove="deleteEnvironment"
      @bring-secrets="pickSecretsFolder"
    />

    <CodePanel
      v-if="showCode && workspace && selected"
      :root="workspace.root"
      :entry="toEntry(selected)"
      :environment-id="activeEnvId"
      :environment-name="environments.find((e) => e.id === activeEnvId)?.name ?? ''"
      @close="showCode = false"
    />

    <CookiesPanel
      v-if="showCookies && workspace"
      :root="workspace.root"
      :environment-id="activeEnvId"
      :environment-name="environments.find((e) => e.id === activeEnvId)?.name ?? ''"
      @close="showCookies = false"
    />

    <TokensPanel
      v-if="showTokens && workspace"
      :root="workspace.root"
      :environment-id="activeEnvId"
      :environment-name="environments.find((e) => e.id === activeEnvId)?.name ?? ''"
      :names="requestNames"
      :unsaved="dirty.size"
      @open="openFromTokens"
      @close="showTokens = false"
    />

    <div v-if="pendingLink" class="link-ask card" role="alertdialog" :aria-label="$t('Open link')">
      <p>
        {{ $t("This link opens") }} <b>{{ pendingLink.name || pendingLink.text }}</b>
        <template v-if="pendingLink.repo">
          {{ $t("from") }} <code>{{ pendingLink.repo }}</code><template v-if="pendingLink.workspace">{{ $t(", folder") }} <code>{{ pendingLink.workspace }}</code></template>
        </template>{{ $t(". Pick that folder in your clone once; Pulpo remembers it.") }}
      </p>
      <div class="link-actions">
        <button class="ghost" @click="pendingLink = null">{{ $t("Cancel") }}</button>
        <button class="primary" @click="pickLinkFolder">{{ $t("Choose folder…") }}</button>
      </div>
    </div>

    <div v-if="chaining" class="link-ask card" role="dialog" :aria-label="$t('Make a flow')">
      <p>
        {{ $t("Pulpo finds which response feeds which request (") }}<code v-pre>{{orderId}}</code> ← <code>id</code> {{ $t("of") }}
        <code>POST /orders</code>{{ $t(") from saved examples and the folder's OpenAPI contract, and makes a flow that passes those values.") }}
      </p>
      <form class="flow-pick" @submit.prevent="confirmChain">
        <input v-model="chaining.name" :placeholder="$t('Flow name')" spellcheck="false" :aria-label="$t('Flow name')" />
        <button class="ghost" :disabled="chaining.busy || !chaining.name.trim()">
          {{ chaining.busy ? $t("Working…") : $t("Make flow") }}
        </button>
      </form>
      <label class="check">
        <input v-model="chaining.run" type="checkbox" />
        {{ $t("Also call the API in order to learn from real responses ({0})", { 0: environments.find((e) => e.id === activeEnvId)?.name || "no environment" }) }}
      </label>
      <pre v-if="chaining.result" class="chain-result">{{ chaining.result }}</pre>
      <div class="link-actions">
        <button class="ghost" @click="chaining = null">{{ $t("Close") }}</button>
      </div>
    </div>

    <div v-if="addingToFlow" class="link-ask card" role="dialog" :aria-label="$t('Add to flow')">
      <p>
        {{ $t("Add") }} <b>{{ requests.find((n) => n.id === addingToFlow)?.name ?? addingToFlow }}</b> {{ $t("as the last step of a flow:") }}
      </p>
      <div class="flow-pick">
        <button v-for="f in flows" :key="f.id" class="ghost" @click="addToFlow(f.id)">{{ f.name }}</button>
      </div>
      <form class="flow-pick" @submit.prevent="newFlowForStep.trim() && addToFlow('', newFlowForStep.trim())">
        <input v-model="newFlowForStep" :placeholder="$t('Or a new flow: Book a visit')" spellcheck="false" />
        <button class="ghost" :disabled="!newFlowForStep.trim()">{{ $t("Create") }}</button>
      </form>
      <div class="link-actions">
        <button class="ghost" @click="addingToFlow = null">{{ $t("Cancel") }}</button>
      </div>
    </div>

    <MockPanel v-if="showMock && workspace" :workspace="workspace" @close="showMock = false" />
    <AiPanel v-if="showAi && workspace" v-model:live="aiLive" :workspace="workspace" @close="showAi = false" />
    <PluginsPanel v-if="showPlugins && workspace" :root="workspace.root" @close="showPlugins = false" />
    <PushPanel
      v-if="showPush && workspace"
      :root="workspace.root"
      :collection="workspace.name"
      :environment-id="activeEnvId"
      :environment-name="activeEnvName"
      @close="showPush = false"
    />
    <CapturePanel
      v-if="showCapture && workspace"
      :root="workspace.root"
      :suggestions="captureTargets"
      @close="showCapture = false"
      @saved="afterCapture"
    />
    <HistoryPanel
      v-if="showHistory && workspace"
      v-model:settings="historySettings"
      :root="workspace.root"
      :known="requestNames"
      @close="showHistory = false"
      @open="(id) => { showHistory = false; openRequestById(id); }"
    />
    <ChatPanel
      v-if="showChat && workspace"
      :root="workspace.root"
      :collection="workspace.name"
      :allowed="workspace.aiAllowed ?? []"
      :app-state="screenState"
      :context="chatContext"
      :prefill="chatPrefill"
      @close="showChat = false"
      @open-request="openRequestById"
      @changed="afterContracts"
      @open-flow="(id) => flows.some((f) => f.id === id) && openFlow(id)"
    />

    <ContractsPanel
      v-if="showContracts && workspace"
      :workspace="workspace"
      @changed="afterContracts"
      @open="(id) => { showContracts = false; openRequestFromFlow(id); }"
      @edit="(path) => { showContracts = false; editingContract = path; }"
      @close="showContracts = false"
    />

    <OpenApiEditor
      v-if="editingContract && workspace"
      :workspace="workspace"
      :contract="editingContract"
      @contracts="editingContract = null; showContracts = true"
      @close="editingContract = null"
    />

    <GitPanel
      v-if="showGit && workspace"
      ref="gitPanel"
      :collection="workspace.name"
      @accounts="showGitAccounts = true"
      :root="workspace.root"
      :unsaved="dirty.size"
      :names="requestNames"
      @open="(id) => { showGit = false; openFromTokens(id); }"
      @reload="organize(async () => {}).then(checkDrift)"
      @close="showGit = false"
    />

    <GitAccountsPanel
      v-if="showGitAccounts"
      @close="showGitAccounts = false"
      @changed="gitPanel?.loadAccounts()"
      @opened="(root) => { showGitAccounts = false; showGit = false; openRoot(root); }"
    />

    <ExportDialog
      v-if="exporting !== null && workspace"
      :root="workspace.root"
      :folder-id="exporting"
      :environments="environments"
      @close="exporting = null"
    />

    <ImportDialog
      v-if="showImport && workspace"
      ref="importDialog"
      :target="folderId"
      :available="!!backend.importInto"
      :blocked="importBlocked"
      @close="showImport = false"
      @file="importFile"
      @text="runImport({ text: $event })"
    />

    <main
      v-if="!(workspace && (selected || editingFolder !== null || runnerFolder !== null || flowView !== null))"
      class="welcome"
    >
      <div class="hello card">
        <img src="/pulpo.svg" width="72" height="72" alt="" />
        <h1>{{ workspace ? workspace.name : $t("Welcome to Pulpo") }}</h1>
        <template v-if="workspace">
          <p v-if="requests.length" class="muted">{{ $t("Pick a request in the sidebar, or press") }} <kbd>Ctrl+K</kbd> {{ $t("to search.") }}</p>
          <p v-else class="muted">{{ $t("This workspace has no requests yet. Use") }} <strong>{{ $t("+ Request") }}</strong> {{ $t("or") }} <strong>{{ $t("Import") }}</strong> {{ $t("in the sidebar.") }}</p>
        </template>
        <template v-else>
          <p class="muted">{{ $t("Your collections live as plain files in a folder of your repo.") }}</p>
          <div class="buttons">
            <button class="primary" @click="openFolder">{{ $t("Open a workspace folder") }}</button>
            <button class="ghost" @click="createWorkspace">{{ $t("Create a workspace in a folder") }}</button>
          </div>
        </template>
        <p v-if="problem" class="problem">{{ problem.message }}</p>
      </div>
    </main>
  </div>
</template>

<style scoped>
.layout {
  display: grid;
  grid-template-columns: 78px clamp(200px, 22vw, 290px) minmax(0, 1fr);
  height: 100%;
}
.side-panel {
  display: flex;
  flex-direction: column;
  padding: 16px 12px;
  background: var(--surface);
  border-right: 1px solid var(--border);
  min-width: 0;
  min-height: 0;
}
main {
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding: 14px 18px;
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
}
.topbar,
.actions,
.crumbs,
.statusbar {
  display: flex;
  align-items: center;
  gap: 10px;
}
.topbar {
  justify-content: space-between;
  flex-wrap: wrap;
}
.actions {
  flex-wrap: wrap;
  justify-content: flex-end;
}
.muted {
  color: var(--muted);
}
.title {
  border: 1px solid transparent;
  background: transparent;
  font-weight: 700;
  padding: 2px 6px;
  border-radius: 6px;
  min-width: 240px;
}
.title:hover,
.title:focus {
  border-color: var(--border);
  outline: none;
}
.env {
  border: 1px solid var(--border);
  background: var(--surface);
  border-radius: 8px;
  padding: 6px 8px;
  cursor: pointer;
  max-width: 180px;
}
.ghost {
  border: 1px solid var(--border);
  background: var(--surface);
  border-radius: 8px;
  padding: 6px 12px;
  cursor: pointer;
}
.ghost:disabled {
  color: var(--muted);
  cursor: default;
}
.danger.armed {
  border-color: var(--m-delete);
  color: var(--m-delete);
}
.problem {
  margin: 0;
  padding: 8px 12px;
  border-left: 3px solid var(--m-delete);
  background: var(--surface);
  font-family: var(--mono);
  font-size: 12px;
}
.statusbar {
  justify-content: space-between;
  font-size: 12px;
}
.tabbar {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  margin: -4px 0 -6px;
}
.tabs-scroll {
  display: flex;
  align-items: center;
  gap: 4px;
  flex: 1;
  min-width: 0;
  overflow-x: auto;
}
.bar-right {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
}
.env-pill {
  display: flex;
  align-items: center;
  height: 32px;
  padding: 0 4px;
  border-left: 1px solid var(--border);
  border-right: 1px solid var(--border);
  cursor: pointer;
}
.env-pill:hover {
  background: var(--surface);
}
.env-pill select {
  min-width: 170px;
  max-width: 220px;
  border: none;
  background: transparent;
  color: var(--text);
  padding: 4px 2px;
  cursor: pointer;
  outline: none;
}
.env-pill select option {
  background: var(--surface);
}
.save-group {
  display: inline-flex;
  align-items: stretch;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface);
}
.save-group.pending {
  border-color: var(--accent);
}
.save-group :deep(.save-more .icon-btn) {
  width: 28px;
  border: none;
  border-left: 1px solid var(--border);
  border-radius: 0 8px 8px 0;
}
.save-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 32px;
  padding: 0 12px;
  border: none;
  border-radius: 8px 0 0 8px;
  background: none;
  cursor: pointer;
}
.save-btn svg {
  width: 16px;
  height: 16px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.7;
  stroke-linejoin: round;
}
.save-btn:disabled {
  color: var(--muted);
  cursor: default;
}
.save-group.pending .save-btn {
  color: var(--accent);
}
.save-group.pending .save-btn:hover {
  background: var(--accent-soft);
}
main.has-rail {
  padding-right: 66px;
}
.right-rail {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  width: 48px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding-top: 10px;
  border-left: 1px solid var(--border);
  background: var(--bg);
  z-index: 5;
}
.rail-rule {
  width: 24px;
  height: 1px;
  margin: 4px 0;
  background: var(--border);
}
.mono {
  font-family: var(--mono, monospace);
  color: var(--text);
}
.tab-col {
  max-width: 80px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 10.5px;
  font-weight: 600;
  padding: 1px 6px;
  border-radius: 6px;
  background: var(--surface-2);
  color: var(--muted);
}
.tab.on .tab-col {
  background: var(--accent-soft);
  color: var(--accent);
}
.tab {
  display: flex;
  align-items: center;
  gap: 6px;
  max-width: 220px;
  border: 1px solid transparent;
  border-radius: 8px;
  background: transparent;
  padding: 5px 8px;
  cursor: pointer;
  color: var(--muted);
  flex: none;
}
.tab:hover {
  background: var(--surface);
}
.tab.on {
  background: var(--surface);
  border-color: var(--border);
  color: var(--text);
}
.tab .badge {
  font: 600 10px var(--mono);
}
.tab-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.tab .dirty {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--accent);
  flex: none;
}
.tab .close {
  opacity: 0;
  font-size: 11px;
  padding: 0 2px;
}
.tab:hover .close,
.tab.on .close {
  opacity: 0.7;
}
.m-get { color: var(--m-get); }
.m-post { color: var(--m-post); }
.m-put { color: var(--m-put); }
.m-patch { color: var(--m-patch); }
.m-delete { color: var(--m-delete); }
.spacer {
  flex: 1;
}
.small {
  padding: 3px 8px;
}
.backdrop {
  position: fixed;
  inset: 0;
  background: rgba(10, 12, 20, 0.45);
  display: grid;
  place-items: center;
  z-index: 10;
}
.shortcuts {
  min-width: 380px;
}
.about {
  width: min(420px, 92vw);
}
.about h2 {
  margin: 0 0 8px;
  font-size: 18px;
}
.about p {
  margin: 6px 0;
}
.lang {
  max-width: 120px;
  padding: 3px 6px;
  font-size: 12px;
}
.about-lang {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  margin-top: 10px;
}
.about footer {
  display: flex;
  justify-content: flex-end;
  margin-top: 12px;
}
.about .link,
.link-plain {
  background: none;
  border: none;
  padding: 0;
  font: inherit;
  cursor: pointer;
}
.about .link {
  color: var(--accent);
}
.link-plain {
  color: inherit;
}
.link-plain:hover {
  color: var(--accent);
}
.shortcuts h2 {
  margin: 0 0 12px;
  font-size: 17px;
}
.shortcuts dl {
  display: grid;
  grid-template-columns: auto 1fr;
  gap: 8px 18px;
  margin: 0;
}
.shortcuts dd {
  margin: 0;
  color: var(--muted);
}
kbd {
  font: 12px var(--mono);
  padding: 2px 6px;
  border: 1px solid var(--border);
  border-bottom-width: 2px;
  border-radius: 5px;
  background: var(--surface-2);
}
main > * {
  flex: none;
}
/* The response panel takes the remaining height; below 240 px the page scrolls instead of overlapping. */
.work.stack {
  display: flex;
  flex-direction: column;
  gap: 14px;
  flex: 1 0 auto;
}
.work.stack > .pane:first-child {
  flex: none;
}
.work .pane {
  display: flex;
  flex-direction: column;
  gap: 14px;
  min-width: 0;
  min-height: 0;
}
.work.stack > .pane:last-child {
  flex: 1 0 240px;
}
.work .pane > :deep(.viewer) {
  flex: 1 0 240px;
}
/* Side by side: each half scrolls by itself and the window does not. */
.work.side {
  display: grid;
  flex: 1 1 0;
  min-height: 320px;
}
.work.side > .pane {
  overflow: auto;
}
.divider {
  cursor: col-resize;
  position: relative;
  touch-action: none;
}
.divider::after {
  content: "";
  position: absolute;
  top: 0;
  bottom: 0;
  left: 4px;
  width: 1px;
  background: var(--border);
}
.divider:hover::after {
  left: 3px;
  width: 3px;
  background: var(--accent);
}
:global(body.dragging-split) {
  cursor: col-resize;
  user-select: none;
}
.icon-btn.on {
  color: var(--accent);
}
.welcome {
  display: grid;
  place-items: center;
}
.hello {
  max-width: 460px;
  text-align: center;
  padding: 36px;
}
.hello h1 {
  margin: 12px 0 4px;
  font-size: 22px;
}
.buttons {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 20px;
}
.primary {
  border: 0;
  border-radius: 8px;
  padding: 10px 16px;
  background: var(--accent);
  color: #fff;
  font-weight: 600;
  cursor: pointer;
}
:deep(.card) {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
  padding: 14px;
  min-width: 0;
}
.secrets-offer {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  padding: 8px 12px;
  border: 1px solid var(--accent);
  border-radius: 8px;
  background: var(--accent-soft);
  font-size: 13px;
}
.secrets-offer code {
  font-size: 12px;
  word-break: break-all;
}
.secrets-offer .grow {
  flex: 1;
}
.notice {
  align-self: center;
  font-size: 12px;
  color: var(--m-get);
  white-space: nowrap;
}
.tab.preview .tab-name {
  font-style: italic;
}
.link-ask {
  position: fixed;
  right: 16px;
  bottom: 16px;
  z-index: 11;
  max-width: min(440px, calc(100vw - 32px));
  display: flex;
  flex-direction: column;
  gap: 10px;
  font-size: 13px;
}
.link-ask p {
  margin: 0;
}
.link-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
.flow-pick {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.flow-pick input {
  flex: 1;
  min-width: 0;
}
.flows-chip {
  white-space: nowrap;
  color: var(--accent);
}
.chain-result {
  margin: 0;
  max-height: 220px;
  overflow: auto;
  font: 11px/1.45 var(--mono);
  background: var(--surface-2);
  border-radius: 6px;
  padding: 8px;
  white-space: pre-wrap;
}
</style>
