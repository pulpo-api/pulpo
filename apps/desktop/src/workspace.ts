import { invoke } from "@tauri-apps/api/core";
import {
  insideTauri,
  sendHttp,
  INTROSPECTION_QUERY,
  SseParser,
  asSendError,
  type Auth,
  type Header,
  type HttpRequest,
  type HttpResponse,
  type SendError,
  type Settings,
} from "./core";
import { sampleEnvironments, sampleWorkspace } from "./sample";
import { resolveText } from "./variables";
import { base64ToBytes } from "./responseFiles";

export type Protocol = "http" | "graphql" | "grpc" | "websocket" | "soap" | "sse" | "socketio" | "mqtt";

export interface Scripts {
  pre: string;
  test: string;
}

export interface RequestEntry {
  id: string;
  name: string;
  protocol: Protocol;
  request: HttpRequest;
  scripts: Scripts;
  /** Named sets of values a flow can send the request with (B11.4). */
  datasets?: Dataset[];
}

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => !!v && typeof v === "object" && !Array.isArray(v);

/** Objects merge key by key; anything else replaces (as `merge_json` in pulpo-core). */
function mergeJson(base: Json, over: Json): Json {
  const out: Json = { ...base };
  for (const [k, v] of Object.entries(over)) out[k] = isObject(out[k]) && isObject(v) ? mergeJson(out[k] as Json, v) : v;
  return out;
}

const VAR_MARK = "@@pulpo-var-";

/** A JSON body that may hold unquoted `{{variables}}` (`"userId": {{userId}}`), parsed with
 * them as marker strings (as `parse_json_body` in pulpo-core); null if it is not JSON. */
function parseJsonBody(body: string): { value: unknown; vars: string[] } | null {
  try {
    return { value: JSON.parse(body), vars: [] };
  } catch {
    /* maybe unquoted variables */
  }
  const vars: string[] = [];
  let out = "";
  let inString = false;
  let escaped = false;
  for (let i = 0; i < body.length; i++) {
    const c = body[i];
    if (!inString && body.startsWith("{{", i)) {
      const end = body.indexOf("}}", i);
      if (end >= 0) {
        out += `"${VAR_MARK}${vars.length}@@"`;
        vars.push(body.slice(i, end + 2));
        i = end + 1;
        continue;
      }
    }
    if (inString) {
      if (escaped) escaped = false;
      else if (c === "\\") escaped = true;
      else if (c === '"') inString = false;
    } else if (c === '"') inString = true;
    out += c;
  }
  try {
    return { value: JSON.parse(out), vars };
  } catch {
    return null;
  }
}

/** The browser preview's `apply_dataset`: the set's fields go into the JSON body and become
 * variables of the send. */
export function withDataset(entry: RequestEntry, name: string, vars: Record<string, string>): { entry: RequestEntry; fields: Record<string, string> } {
  const set = (entry.datasets ?? []).find((d) => d.name === name);
  if (!set) throw `no data set ${name} in ${entry.name}`;
  let data: unknown = {};
  if (set.data.trim()) {
    try {
      data = JSON.parse(set.data);
    } catch {
      // `{"id": {{userId}}}` is JSON once its variables are in.
      try {
        data = JSON.parse(resolveText(set.data, vars, new Set()));
      } catch {
        data = null;
      }
    }
  }
  if (!isObject(data)) throw `data set ${name}: its data is not a JSON object`;
  let body = entry.request.body;
  const parsed = parseJsonBody(body ?? "");
  if (parsed && isObject(parsed.value)) {
    let text = JSON.stringify(mergeJson(parsed.value, data), null, 2);
    parsed.vars.forEach((v, i) => (text = text.split(`"${VAR_MARK}${i}@@"`).join(v)));
    body = text;
  }
  const fields = Object.fromEntries(Object.entries(data).map(([k, v]) => [k, typeof v === "string" ? v : JSON.stringify(v)]));
  return { entry: { ...entry, name: `${entry.name} · ${name}`, request: { ...entry.request, body } }, fields };
}

/** A login of Francisco, of María…: `data` is JSON text whose fields go into the JSON body
 * and are `{{variables}}` of the step. */
export interface Dataset {
  name: string;
  description: string;
  data: string;
}

export interface TestResult {
  name: string;
  passed: boolean;
  error: string | null;
}

export interface RunReport {
  id: string;
  name: string;
  response: HttpResponse | null;
  error: SendError | null;
  tests: TestResult[];
  logs: string[];
  scriptErrors: string[];
  /** 0-based iteration in a run with several. */
  iteration?: number;
  /** Times it was sent (more than 1 after retries). */
  attempts?: number;
}

/** A row of a data file: `{{name}}` and `pm.iterationData` for one iteration. */
export type DataRow = Record<string, string>;

/** How one request runs inside the runner. Mirrors pulpo-core's RunOptions. */
export interface RunOptions {
  iteration: number;
  iterations: number;
  data: DataRow;
  retries: number;
  updateSnapshots: boolean;
  /** One of the request's data sets to send it with ("" or none: as it is). */
  dataset?: string;
}

export interface LoadOptions {
  users: number;
  durationSecs: number;
  rampUpSecs: number;
  data: DataRow[];
}

export interface LoadStats {
  name: string;
  count: number;
  failed: number;
  minMs: number;
  avgMs: number;
  p50Ms: number;
  p90Ms: number;
  p95Ms: number;
  p99Ms: number;
  maxMs: number;
  perSecond: number;
}

export interface LoadSummary {
  users: number;
  elapsedMs: number;
  total: LoadStats;
  requests: LoadStats[];
  errors: string[];
}

export interface LoadProgress {
  elapsedSecs: number;
  done: number;
  failed: number;
}

export function passed(report: RunReport): boolean {
  return !report.error && report.scriptErrors.length === 0 && report.tests.every((t) => t.passed);
}

export type TreeNode =
  | ({ type: "request" } & RequestEntry)
  | {
      type: "folder";
      id: string;
      name: string;
      children: TreeNode[];
      auth?: Auth | null;
      settings?: Settings;
      headers?: Header[];
    };

export interface Workspace {
  root: string;
  name: string;
  tree: TreeNode[];
  /** The AIs the team lets this collection use (`ai.allowed` in pulpo.yaml); empty: any. */
  aiAllowed?: string[];
  /** The AI app its team recommends (`ai.client` in pulpo.yaml). */
  aiClient?: string | null;
  /** Auth for every request unless a folder or the request sets its own. */
  auth?: Auth | null;
  /** Settings for every request unless a folder or the request sets them. */
  settings?: Settings;
  /** Headers every request sends unless a folder or the request sets the same one. */
  headers?: Header[];
}

/** What a folder (or the workspace) sets for the requests inside. Mirrors pulpo-core. */
export interface FolderMeta {
  name: string;
  headers: Header[];
  auth: Auth | null;
  settings: Settings;
}

/** The folders above an id, from the workspace down (the id itself is not included). */
function levelsAbove(workspace: Workspace, id: string): { id: string; name: string; headers?: Header[] }[] {
  const levels: { id: string; name: string; headers?: Header[] }[] = [
    { id: "", name: workspace.name, headers: workspace.headers },
  ];
  const parts = id.split("/").slice(0, -1);
  let nodes = workspace.tree;
  for (let i = 0; i < parts.length; i++) {
    const folderId = parts.slice(0, i + 1).join("/");
    const folder = nodes.find((n): n is Extract<TreeNode, { type: "folder" }> => n.type === "folder" && n.id === folderId);
    if (!folder) break;
    levels.push({ id: folder.id, name: folder.name, headers: folder.headers });
    nodes = folder.children;
  }
  return levels;
}

/** Headers inherited by a request or folder, with the folder that sets each one. A deeper
 * folder replaces a header with the same name. Mirrors `effective_headers` in pulpo-core. */
export function inheritedHeaders(workspace: Workspace, id: string): { header: Header; from: string }[] {
  let out: { header: Header; from: string }[] = [];
  const same = (a: Header, b: Header) => a.name.trim().toLowerCase() === b.name.trim().toLowerCase();
  for (const level of levelsAbove(workspace, id)) {
    for (const header of level.headers ?? []) {
      out = out.filter((h) => !same(h.header, header));
      if (header.enabled && header.name.trim()) out.push({ header, from: level.name });
    }
  }
  return out;
}

/** The headers a request sends: inherited ones it does not set itself, then its own. */
export function effectiveHeaders(workspace: Workspace, entry: RequestEntry): Header[] {
  const own = entry.request.headers;
  const same = (a: Header, b: Header) => a.name.trim().toLowerCase() === b.name.trim().toLowerCase();
  return [
    ...inheritedHeaders(workspace, entry.id)
      .map((h) => h.header)
      .filter((h) => !own.some((o) => same(o, h))),
    ...own,
  ];
}

/** A setting a request inherits, and who sets it ("" = nobody: the default applies). */
export type InheritedSettings = { [K in keyof Settings]-?: { value: Settings[K]; from: string } };

/** What each setting would be without the request's own: the nearest folder that sets it,
 * else the workspace. Mirrors `effective_settings` in pulpo-core. */
export function inheritedSettings(workspace: Workspace, requestId: string): InheritedSettings {
  const levels: { name: string; settings?: Settings }[] = [{ name: workspace.name, settings: workspace.settings }];
  const parts = requestId.split("/").slice(0, -1);
  let nodes = workspace.tree;
  for (let i = 0; i < parts.length; i++) {
    const id = parts.slice(0, i + 1).join("/");
    const folder = nodes.find((n): n is Extract<TreeNode, { type: "folder" }> => n.type === "folder" && n.id === id);
    if (!folder) break;
    levels.push({ name: folder.name, settings: folder.settings });
    nodes = folder.children;
  }
  const pick = <K extends keyof Settings>(key: K) => {
    const level = [...levels].reverse().find((l) => l.settings?.[key] != null);
    return { value: level?.settings?.[key], from: level?.name ?? "" };
  };
  return {
    timeoutMs: pick("timeoutMs"),
    verifySsl: pick("verifySsl"),
    followRedirects: pick("followRedirects"),
    proxy: pick("proxy"),
  };
}

export type QueryLanguage = "jsonpath" | "jq";

/** A saved response of a request (`<request>.examples/` next to it). Mirrors pulpo-core. */
export interface Example {
  /** File stem, empty for a new one. */
  id: string;
  name: string;
  status: number;
  headers: Header[];
  body: string;
}

/** JSONPath for the browser preview only: $, .key, ['key'], [n], [*] and ..key. The app
 * runs full RFC 9535 JSONPath and jq in pulpo-core. */
function previewJsonPath(root: unknown, expression: string): unknown[] {
  let nodes: unknown[] = [root];
  const tokens = expression.trim().replace(/^\$/, "").match(/\.\.[\w$-]+|\.[\w$-]+|\[\*\]|\.\*|\[\d+\]|\['[^']*'\]/g) ?? [];
  if (tokens.join("") !== expression.trim().replace(/^\$/, "")) {
    throw new Error("The browser preview understands simple paths only ($.a.b[0], [*], ..name); the app runs full JSONPath");
  }
  const children = (n: unknown): unknown[] =>
    Array.isArray(n) ? n : n && typeof n === "object" ? Object.values(n as Record<string, unknown>) : [];
  const descendants = (n: unknown): unknown[] => [n, ...children(n).flatMap(descendants)];
  for (const token of tokens) {
    if (token.startsWith("..")) {
      const key = token.slice(2);
      nodes = nodes.flatMap(descendants).flatMap((n) =>
        n && typeof n === "object" && !Array.isArray(n) && key in (n as object) ? [(n as Record<string, unknown>)[key]] : [],
      );
    } else if (token === "[*]" || token === ".*") {
      nodes = nodes.flatMap(children);
    } else if (token.startsWith("[") && /\d/.test(token[1])) {
      const i = Number(token.slice(1, -1));
      nodes = nodes.flatMap((n) => (Array.isArray(n) && i < n.length ? [n[i]] : []));
    } else {
      const key = token.startsWith("[") ? token.slice(2, -2) : token.slice(1);
      nodes = nodes.flatMap((n) =>
        n && typeof n === "object" && !Array.isArray(n) && key in (n as object) ? [(n as Record<string, unknown>)[key]] : [],
      );
    }
  }
  return nodes;
}

export type CodeLanguage = "curl" | "fetch" | "axios" | "python" | "java" | "go" | "csharp" | "powershell";

export const CODE_LANGUAGES: Record<CodeLanguage, string> = {
  curl: "curl (bash)",
  fetch: "JavaScript fetch",
  axios: "JavaScript axios",
  python: "Python requests",
  java: "Java HttpClient",
  go: "Go net/http",
  csharp: "C# HttpClient",
  powershell: "PowerShell",
};

export interface CodeOptions {
  /** Replace {{variables}} with the environment's values. */
  resolve: boolean;
  /** Also secrets and values set by scripts (usually tokens). */
  includeSecrets: boolean;
}

/** A curl for the browser preview (no Rust there): unresolved, auth and folder headers in. */
function previewCurl(workspace: Workspace, entry: RequestEntry): string {
  const r = entry.request;
  const quote = (text: string) => `'${text.replace(/'/g, "'\\''")}'`;
  const parts = [`curl ${quote(r.url)}`];
  if (r.method !== "GET") parts.push(`-X ${r.method}`);
  const headers = effectiveHeaders(workspace, entry).filter((h) => h.enabled && h.name.trim());
  for (const h of headers) parts.push(`-H ${quote(`${h.name}: ${h.value}`)}`);
  const auth = r.auth ?? inheritedAuth(workspace, entry.id).auth;
  if (auth.type === "bearer") parts.push(`-H ${quote(`Authorization: Bearer ${auth.token}`)}`);
  if (auth.type === "basic") parts.push(`-u ${quote(`${auth.username}:${auth.password}`)}`);
  if (auth.type === "apiKey" && auth.in === "header") parts.push(`-H ${quote(`${auth.key}: ${auth.value}`)}`);
  if (r.form) {
    for (const f of r.form.fields.filter((f) => f.enabled && f.name)) {
      parts.push(r.form.kind === "urlencoded" ? `--data-urlencode ${quote(`${f.name}=${f.value}`)}` : `-F ${quote(`${f.name}=${f.file ? "@" : ""}${f.value}`)}`);
    }
  } else if (r.bodyFile) parts.push(`--data-binary ${quote(`@${r.bodyFile}`)}`);
  else if (r.body) parts.push(`--data-raw ${quote(r.body)}`);
  parts.push("-L");
  return `# Browser preview: path params and query API keys are applied by the desktop app.\n${parts.join(" \\\n  ")}`;
}

/** What an organize operation did: the node's id afterwards and every id that changed
 * (old, new). Ids inside a renamed folder change the same way. */
export interface Organized {
  id: string;
  renamed: [string, string][];
}

/** Applies the id changes of an organize operation to one id. */
export function remapId(id: string, renamed: [string, string][]): string {
  for (const [from, to] of renamed) {
    if (id === from) return to;
    if (id.startsWith(`${from}/`)) return to + id.slice(from.length);
  }
  return id;
}

/** A client certificate (mTLS) of this machine, in `.pulpo/certificates.json`. */
export interface ClientCertificate {
  /** api.bank.test, api.bank.test:8443 or *.bank.test */
  host: string;
  cert?: string;
  key?: string;
  pfx?: string;
  /** Usually a {{secret variable}} of the environment. */
  passphrase?: string;
}

/** The certificate the desktop app would use for a URL (exact host first, then *.domain).
 * Mirrors `certificates::find` in pulpo-core. */
export function certificateFor(all: ClientCertificate[], url: string): ClientCertificate | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  const host = parsed.hostname.toLowerCase();
  const port = parsed.port || (parsed.protocol === "https:" ? "443" : "80");
  const matches = (c: ClientCertificate, wildcard: boolean) => {
    const [name, entryPort] = c.host.trim().toLowerCase().split(/:(?=\d+$)/);
    if (entryPort && entryPort !== port) return false;
    return name.startsWith("*.") ? wildcard && host.endsWith(name.slice(1)) : !wildcard && host === name;
  };
  return all.find((c) => matches(c, false)) ?? all.find((c) => matches(c, true)) ?? null;
}

/** Where a request's auth comes from when it does not set its own. */
export interface InheritedAuth {
  auth: Auth;
  /** Folder id, or "" for the workspace (pulpo.yaml). */
  sourceId: string;
  sourceName: string;
  /** False when nothing up the tree sets an auth. */
  found: boolean;
}

/** The auth a request inherits: the nearest folder that sets one, else the workspace.
 * Mirrors `effective_auth` in pulpo-core. */
export function inheritedAuth(workspace: Workspace, requestId: string): InheritedAuth {
  const parts = requestId.split("/").slice(0, -1);
  const folders: { id: string; name: string; auth?: Auth | null }[] = [];
  let nodes = workspace.tree;
  for (let i = 0; i < parts.length; i++) {
    const id = parts.slice(0, i + 1).join("/");
    const folder = nodes.find((n): n is Extract<TreeNode, { type: "folder" }> => n.type === "folder" && n.id === id);
    if (!folder) break;
    folders.push(folder);
    nodes = folder.children;
  }
  for (const folder of folders.reverse()) {
    if (folder.auth) return { auth: folder.auth, sourceId: folder.id, sourceName: folder.name, found: true };
  }
  if (workspace.auth) return { auth: workspace.auth, sourceId: "", sourceName: workspace.name, found: true };
  return { auth: { type: "none" }, sourceId: "", sourceName: workspace.name, found: false };
}

export interface Variable {
  name: string;
  value: string;
  secret: boolean;
  /** For secrets: whether a value is stored in the keychain. */
  hasValue: boolean;
}

export interface Environment {
  id: string;
  name: string;
  variables: Variable[];
}

/** A cookie of an environment's jar (`.pulpo/cookies.json`). Mirrors pulpo-core. */
export interface Cookie {
  name: string;
  value: string;
  domain: string;
  /** Only that exact host gets it back (the server sent no Domain). */
  hostOnly: boolean;
  path: string;
  /** Unix seconds; null = session cookie. */
  expires: number | null;
  secure: boolean;
  httpOnly: boolean;
  sameSite: string | null;
}

export type ExportFormat = "postman" | "openApi" | "http" | "html";

export interface Contract {
  path: string;
  kind: "openapi" | "swagger" | "proto" | "wsdl" | "graphql";
  title: string;
  operations: number;
  supported: boolean;
  folder: string | null;
  note?: string;
}

export interface DriftItem {
  key: string;
  name: string;
  method: string;
  url: string;
  target: string;
  changes: string[];
}

export interface Drift {
  folder: string;
  source: string;
  title: string;
  added: DriftItem[];
  removed: DriftItem[];
  changed: DriftItem[];
  unchanged: number;
  repeated: number;
  warnings: string[];
}

export interface OpenApiProblem {
  severity: "error" | "warning";
  line: number | null;
  pointer: string;
  message: string;
}

export interface OpenApiOperation {
  method: string;
  path: string;
  summary: string;
  operationId: string;
  tags: string[];
  deprecated: boolean;
  parameters: { name: string; location: string; required: boolean }[];
  body: string[];
  bodyRequired: boolean;
  responses: { status: string; description: string }[];
  line: number | null;
}

export interface OpenApiCheck {
  openapi: string;
  title: string;
  version: string;
  servers: string[];
  problems: OpenApiProblem[];
  operations: OpenApiOperation[];
}

/** A newer Pulpo found in the GitHub releases. */
export interface UpdateInfo {
  version: string;
  current: string;
  notes: string;
  date: string | null;
}

/** A company licence, checked without a connection; it never blocks anything. */
export interface License {
  id: string;
  company: string;
  seats: number;
  issued: string;
  expires: string;
  prioritySupport: boolean;
  expired: boolean;
}

export interface LicenseState {
  license: License | null;
  /** The saved key is no longer valid. */
  problem: string | null;
}

export interface Flow {
  id: string;
  version: number;
  name: string;
  description: string;
  steps: unknown[];
}

export interface GraphqlSchema {
  /** `{"__schema": …}` as JSON text. */
  introspection: string;
  added: string[];
  removed: string[];
  compared: boolean;
  fetchedAt: number;
  cached: boolean;
}

/** One line of a WebSocket conversation. */
export interface WsFrame {
  direction: "sent" | "received" | "info" | "error";
  text: string;
  binary?: boolean;
  /** Milliseconds since the connection opened. */
  atMs: number;
}

export interface MockRoute {
  method: string;
  /** `/orders/:id`. */
  path: string;
  name: string;
  /** `example` or `openapi`. */
  source: string;
  answers: { name: string; status: number; headers: Header[]; body: string }[];
}

export interface MockHit {
  method: string;
  path: string;
  status: number;
  /** `Request · example`, empty when no route matched. */
  matched: string;
  atMs: number;
}

export interface SoapOperation {
  /** `Service/Port/Operation`. */
  path: string;
  service: string;
  port: string;
  name: string;
  address: string;
  soapAction: string;
  version: string;
  style: string;
  /** `{namespace}name` of the Body's first element. */
  bodyElement: string;
  envelope: string;
  headers: [string, string][];
  documentation?: string;
}

export interface GrpcMethod {
  /** `package.Service/Method`. */
  path: string;
  service: string;
  name: string;
  clientStreaming: boolean;
  serverStreaming: boolean;
  input: string;
  output: string;
  /** A JSON message with every field. */
  example: string;
}

export interface GrpcSchema {
  source: string;
  methods: GrpcMethod[];
}

/** A line of an MQTT session: a message received or sent, or Pulpo's own `info`/`error`. */
export interface MqttMessage {
  direction: "received" | "sent" | "info" | "error";
  topic: string;
  payload: string;
  qos?: number;
  retain?: boolean;
  atMs: number;
}

export interface MqttSession {
  publish(topic: string, payload: string, qos: number, retain: boolean): Promise<void>;
  close(): Promise<void>;
}

/** One event of a Server-Sent Events stream; `info`/`error` are Pulpo's own lines. */
export interface SseEvent {
  event: string;
  data: string;
  id?: string | null;
  atMs: number;
}

export interface SseStream {
  stop(): Promise<void>;
}

export interface WsConnection {
  send(text: string): Promise<void>;
  close(): Promise<void>;
}

export interface FlowPlanNode {
  path: string;
  depth: number;
  kind: "request" | "flow" | "wait" | "push" | "missing";
  condition?: string;
  forEach?: string;
  retry?: string;
  target: string;
  name: string;
  method: string;
  url: string;
  save: string[];
  expect: number | null;
  problem?: string;
  /** Data sets of the request: [name, description]. */
  datasets?: [string, string][];
  /** The data set the flow sends the step with. */
  dataset?: string;
}

export interface FlowStepEvent {
  path: string;
  state: "running" | "passed" | "failed" | "skipped";
  report?: RunReport;
  saved?: Record<string, string>;
  iteration?: string;
  note?: string;
}

/** The user's own AI for the chat: where it is and which model. */
export interface AiProvider {
  kind: "openai" | "anthropic" | "ollama";
  baseUrl: string;
  model: string;
  /** The connection whose key this is (none: the key shared by its address, as before). */
  keyId?: string;
}

export type GitProvider = "github" | "gitlab" | "bitbucket" | "gitea";

/** One of the person's git accounts; its token stays in the keychain. */
export interface GitAccount {
  id: string;
  provider: GitProvider;
  host: string;
  login: string;
  name: string;
  email: string;
  gitUsername?: string;
  /** Where its token lives: pasted (keychain), Git Credential Manager, or a code sign-in. */
  source?: "keychain" | "credentialManager" | "oauth";
}

export interface GitDeviceStart {
  deviceCode: string;
  userCode: string;
  verificationUri: string;
  verificationUriComplete: string;
  interval: number;
  expiresIn: number;
}

export interface GitShared {
  invitations: { id: number; fullName: string; inviter: string }[];
  repos: { fullName: string; cloneUrl: string; private: boolean; canPush: boolean | null; updated: string }[];
}

/** One of the person's AIs, with a name: "Claude · Company A", "Ollama · personal". */
export interface AiConnection {
  id: string;
  name: string;
  preset: string;
  provider: AiProvider;
}

export interface ChatToolCall {
  id: string;
  name: string;
  arguments: Record<string, unknown>;
}

/** A chat message as the core keeps it, the same for every provider. */
export interface ChatMessage {
  role: "user" | "assistant" | "tool";
  content: string;
  toolCalls?: ChatToolCall[];
  toolCallId?: string;
  isError?: boolean;
  /** The provider's own form of the turn, sent back unchanged. */
  raw?: unknown;
}

/** What the user's AI asks the window to show. */
export interface LiveAction {
  action: "open_request" | "open_flow";
  id: string;
}

/** One send of the global history (`.pulpo/history.jsonl`). */
export interface HistoryEntry {
  at: string;
  requestId: string;
  name: string;
  method: string;
  /** As in the collection, with its {{variables}}. */
  url: string;
  environment: string;
  dataset?: string;
  status?: number;
  error?: string;
  durationMs?: number;
  sizeBytes?: number;
  testsPassed: number;
  testsFailed: number;
  requestBody?: string;
  responseBody?: string;
}

/** A workspace plugin (`plugins/<id>/`): what it gives, or why it does not load. */
export interface PluginInfo {
  id: string;
  name: string;
  description: string;
  version: string;
  permissions: string[];
  functions: string[];
  auths: string[];
  error?: string;
}

/** A push that arrived, decrypted (B5.8). */
export interface PushMessage {
  /** Milliseconds since 1970. */
  receivedAt: number;
  source: "webpush" | "fcm";
  title: string;
  body: string;
  data: unknown;
  /** The decrypted payload as it came. */
  text: string;
}

export interface PushState {
  /** What a browser's `subscription.toJSON()` gives: `{endpoint, keys: {p256dh, auth}}`. */
  subscription: { endpoint: string; keys: { p256dh: string; auth: string } } | null;
  vapidKey: string | null;
  listening: boolean;
  /** The FCM registration of the chosen environment. */
  fcm: { token: string; projectId: string; listening: boolean } | null;
  /** The Firebase project the environment points to, or why it does not. */
  firebaseProject: string | null;
  firebaseProblem: string | null;
  messages: PushMessage[];
}

export interface PushEvent {
  root: string;
  source: "webpush" | "fcm";
  message: PushMessage | null;
  problem: string | null;
  listening: boolean;
}

/** One call that went through the capture proxy. */
export interface CapturedCall {
  id: number;
  at: string;
  method: string;
  url: string;
  headers: [string, string][];
  body: string;
  status: number;
  responseHeaders: [string, string][];
  responseBody: string;
  durationMs: number;
  error?: string;
}

export interface CaptureOptions {
  target: string;
  port: number;
  cors: boolean;
  lan: boolean;
}

/** What "new flow from a HAR" made. */
export interface HarFlow {
  flow: Flow;
  folderId: string;
  requests: number;
  links: string[];
  warnings: string[];
}

/** One run of "run with each data set". */
export interface EachRun {
  dataset: string;
  report?: FlowReport;
  error?: string;
  durationMs: number;
}

export interface FlowReport {
  flow: string;
  passed: boolean;
  steps: FlowStepEvent[];
}

export interface LinkTarget {
  link: { repo: string; workspace: string; name: string; request: string };
  root: string | null;
}

export interface DiffItem {
  id: string;
  name: string;
  folder: string[];
  method: string;
  url: string;
}

export interface CollectionDiff {
  from: string;
  to: string;
  added: DiffItem[];
  removed: DiffItem[];
  changed: { item: DiffItem; was: DiffItem | null; changes: string[] }[];
  folders: string[];
  environments: string[];
  /** Flow steps this change breaks. */
  brokenFlows?: string[];
}

export interface GitPanel {
  /** Where it pushes: `owner/repo`, and the full address. */
  remote?: string | null;
  remoteUrl?: string | null;
  status: {
    repo: boolean;
    branch: string;
    upstream: string | null;
    ahead: number;
    behind: number;
    files: { path: string; state: string }[];
  };
  branches: string[];
  changes: CollectionDiff | null;
}

export interface Exported {
  text: string;
  fileName: string;
  requests: number;
  warnings: string[];
}

export interface ImportSummary {
  format:
    | "postmanCollection"
    | "postmanEnvironment"
    | "openApi"
    | "curl"
    | "insomnia"
    | "bruno"
    | "hoppscotch"
    | "har"
    | "httpFile"
    | null;
  folderId: string;
  folders: number;
  requests: number;
  environments: string[];
  warnings: string[];
}

export interface CollectionError {
  kind: "notAWorkspace" | "alreadyAWorkspace" | "invalidFile" | "invalidPath" | "io";
  message: string;
}

export function asCollectionError(error: unknown): CollectionError {
  if (error && typeof error === "object" && "kind" in error && "message" in error) return error as CollectionError;
  return { kind: "io", message: String(error) };
}

/** Plain deep copy. Works on Vue reactive proxies, unlike structuredClone. */
export function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

/** The request with every field present and in a fixed key order, so that comparing
 * snapshots (unsaved changes) does not depend on the order fields were added in. */
export function canonicalRequest(r: HttpRequest): HttpRequest {
  const s = r.settings ?? {};
  const settings: Settings = {};
  if (s.timeoutMs != null) settings.timeoutMs = s.timeoutMs;
  if (s.verifySsl != null) settings.verifySsl = s.verifySsl;
  if (s.followRedirects != null) settings.followRedirects = s.followRedirects;
  if (s.proxy != null) settings.proxy = s.proxy;
  return {
    method: r.method,
    url: r.url,
    headers: r.headers,
    body: r.body ?? null,
    form: r.form ?? null,
    bodyFile: r.bodyFile ?? null,
    disabledParams: r.disabledParams ?? [],
    pathParams: r.pathParams ?? [],
    auth: r.auth ?? null,
    cookies: r.cookies ?? true,
    settings,
    graphql: r.graphql
      ? { query: r.graphql.query, variables: r.graphql.variables ?? "", operationName: r.graphql.operationName ?? null }
      : null,
    messages: (r.messages ?? []).map((m) => ({ name: m.name, body: m.body })),
    grpc: r.grpc ? { method: r.grpc.method ?? "", protoFiles: [...(r.grpc.protoFiles ?? [])] } : null,
    soap: r.soap ? { wsdl: r.soap.wsdl ?? "", operation: r.soap.operation ?? "" } : null,
    socketio: r.socketio
      ? { namespace: r.socketio.namespace ?? "/", path: r.socketio.path ?? "/socket.io", auth: r.socketio.auth ?? "" }
      : null,
    mqtt: r.mqtt
      ? {
          clientId: r.mqtt.clientId ?? "",
          username: r.mqtt.username ?? "",
          password: r.mqtt.password ?? "",
          subscribe: [...(r.mqtt.subscribe ?? [])],
          qos: r.mqtt.qos ?? 0,
          retain: r.mqtt.retain ?? false,
        }
      : null,
  };
}

export function toEntry(node: Extract<TreeNode, { type: "request" }>): RequestEntry {
  const { id, name, protocol, request, scripts, datasets } = node;
  return clone({
    id,
    name,
    protocol,
    request: canonicalRequest(request),
    scripts: scripts ?? { pre: "", test: "" },
    datasets: datasets ?? [],
  });
}

/** Where the workspace lives: real files in the desktop app, memory in the browser preview. */
export interface WorkspaceBackend {
  readonly persistent: boolean;
  pickFolder(): Promise<string | null>;
  open(root: string): Promise<Workspace>;
  init(root: string, name: string): Promise<Workspace>;
  save(root: string, entry: RequestEntry): Promise<void>;
  createRequest(root: string, folderId: string, name: string): Promise<RequestEntry>;
  createFolder(root: string, parentId: string, name: string): Promise<string>;
  deleteRequest(root: string, id: string): Promise<void>;
  listEnvironments(root: string): Promise<Environment[]>;
  saveEnvironment(root: string, env: Environment): Promise<void>;
  createEnvironment(root: string, name: string): Promise<Environment>;
  deleteEnvironment(root: string, id: string): Promise<void>;
  /** The request as code; folders give it their auth, headers and settings. */
  generateCode(
    root: string,
    entry: RequestEntry,
    environmentId: string,
    language: CodeLanguage,
    options: CodeOptions,
  ): Promise<string>;
  listExamples(root: string, requestId: string): Promise<Example[]>;
  /** Saves an example (new when its id is empty) and returns it with its id. */
  saveExample(root: string, requestId: string, example: Example): Promise<Example>;
  deleteExample(root: string, requestId: string, id: string): Promise<void>;
  /** Runs a JSONPath or jq query over a response body. */
  queryJson(body: string, language: QueryLanguage, expression: string): Promise<unknown[]>;
  /** Saves a response body to a file the user picks; returns where, or null if cancelled. */
  saveResponse(response: HttpResponse, suggestedName: string): Promise<string | null>;
  /** Values set by scripts for an environment ("" = none), from `.pulpo/local.json`. */
  localValues(root: string, environmentId: string): Promise<Record<string, string>>;
  /** What a folder ("" = the workspace) sets for the requests inside. */
  folderMeta(root: string, folderId: string): Promise<FolderMeta>;
  /** Saves headers, auth and settings of a folder (the name is kept). */
  saveFolderMeta(root: string, folderId: string, meta: FolderMeta): Promise<void>;
  folderScripts(root: string, folderId: string): Promise<Scripts>;
  saveFolderScripts(root: string, folderId: string, scripts: Scripts): Promise<void>;
  /** Renames a request or folder; its file name follows. */
  renameNode(root: string, id: string, name: string): Promise<Organized>;
  /** Moves a request or folder into `target` at `index` (counted without the node). */
  moveNode(root: string, id: string, target: string, index: number): Promise<Organized>;
  /** Copies a request or folder right after it. */
  duplicateNode(root: string, id: string): Promise<Organized>;
  deleteFolder(root: string, id: string): Promise<void>;
  /** Client certificates (mTLS) of this machine. */
  listCertificates(root: string): Promise<ClientCertificate[]>;
  saveCertificates(root: string, certificates: ClientCertificate[]): Promise<void>;
  /** Replaces the settings of a folder ("" = the workspace). */
  saveFolderSettings(root: string, folderId: string, settings: Settings): Promise<void>;
  /** The cookie jar of an environment ("" = no environment). */
  listCookies(root: string, environmentId: string): Promise<Cookie[]>;
  /** Replaces the cookie jar of an environment. */
  saveCookies(root: string, environmentId: string, cookies: Cookie[]): Promise<void>;
  /** Sets (or clears, with null) the auth of a folder; "" = the workspace. */
  saveFolderAuth(root: string, folderId: string, auth: Auth | null): Promise<void>;
  /** Desktop only: imports a file (or pasted text) with the Rust importers. */
  importInto?(root: string, folderId: string, source: { path?: string; text?: string }): Promise<ImportSummary>;
  pickImportFile?(): Promise<string | null>;
  /** Desktop only: a folder ("" = everything) as Postman, OpenAPI or a .http file. */
  exportCollection?(root: string, folderId: string, format: ExportFormat): Promise<Exported>;
  /** Desktop only: an environment as a Postman environment. */
  exportEnvironment?(root: string, environmentId: string): Promise<Exported>;
  /** Desktop only: finds which response feeds which request and saves it as a flow. */
  chainToFlow?(root: string, folderId: string, environmentId: string, run: boolean, name: string): Promise<[string, string]>;
  /** Desktop only: API contracts of the repository and the folders made from them. */
  scanContracts?(root: string): Promise<Contract[]>;
  syncStatus?(root: string): Promise<({ Ok: Drift } | { Err: string })[]>;
  /** Opens a GitHub or Pulpo page in the system browser. */
  openLink?(url: string): Promise<void>;
  /** Desktop only: a newer Pulpo in the GitHub releases (null: this is the newest). */
  updateCheck?(): Promise<UpdateInfo | null>;
  /** Desktop only: downloads and installs what updateCheck found, then restarts. */
  updateInstall?(): Promise<void>;
  /** Desktop only: the company licence on this computer (B12.1). */
  licenseState?(): Promise<LicenseState>;
  licenseAdd?(key: string): Promise<License>;
  licenseRemove?(): Promise<void>;
  onUpdateProgress?(handler: (progress: { downloaded: number; total: number | null }) => void): Promise<() => void>;
  /** Desktop only: the OpenAPI editor (checks against the official schema, reads and saves the file). */
  openapiCheck?(text: string): Promise<OpenApiCheck>;
  contractRead?(root: string, contract: string): Promise<string>;
  contractSave?(root: string, contract: string, text: string): Promise<void>;
  syncLink?(root: string, folderId: string, contract: string): Promise<Drift>;
  syncImport?(root: string, contract: string): Promise<ImportSummary>;
  syncApply?(root: string, folderId: string, selection: { add: string[]; update: string[]; remove: string[] }): Promise<{
    added: string[];
    updated: string[];
    removed: string[];
  }>;
  /** Desktop only: flows (features told as a sequence of requests). */
  listFlows?(root: string): Promise<Flow[]>;
  flowPlan?(root: string, id: string): Promise<FlowPlanNode[]>;
  flowYaml?(root: string, id: string): Promise<string>;
  saveFlowYaml?(root: string, id: string, yaml: string): Promise<Flow>;
  createFlow?(root: string, name: string): Promise<Flow>;
  deleteFlow?(root: string, id: string): Promise<void>;
  addFlowStep?(root: string, flowId: string, requestId: string): Promise<Flow>;
  moveFlowStep?(root: string, flowId: string, from: number, to: number): Promise<Flow>;
  /** Saves the data set a top-level request step is sent with ("" = the request as it is). */
  setFlowStepDataset?(root: string, flowId: string, index: number, dataset: string): Promise<Flow>;
  /** What the mock server would answer for a folder (`""` = the workspace). */
  mockRoutes?(root: string, folder: string): Promise<MockRoute[]>;
  mockStart?(root: string, folder: string, port: number): Promise<{ url: string; folder: string }>;
  mockStop?(): Promise<void>;
  mockStatus?(): Promise<{ url: string; folder: string } | null>;
  onMockHit?(handler: (hit: MockHit) => void): Promise<() => void>;
  /** Desktop only: the live bridge that lets the user's AI see this window (via `mcp`). */
  liveStart?(root: string): Promise<void>;
  liveStop?(): Promise<void>;
  liveUpdate?(root: string, state: unknown): Promise<void>;
  onLiveAction?(handler: (action: LiveAction) => void): Promise<() => void>;
  /** Desktop only: how an MCP client starts this app as the server of a workspace. */
  mcpCommand?(root: string): Promise<{ command: string; args: string[] }>;
  /** Desktop only: the chat with the user's own AI. Keys stay in the keychain. */
  chatKeyStatus?(provider: AiProvider): Promise<boolean>;
  chatSetKey?(provider: AiProvider, key: string): Promise<void>;
  chatConnections?(): Promise<AiConnection[]>;
  chatSaveConnections?(connections: AiConnection[]): Promise<void>;
  /** The connection a collection uses (kept in its .pulpo/, never in git). */
  chatWorkspaceConnection?(root: string): Promise<string | null>;
  chatSetWorkspaceConnection?(root: string, id: string | null): Promise<void>;
  chatComplete?(provider: AiProvider, context: string, messages: ChatMessage[]): Promise<ChatMessage>;
  chatTool?(root: string, name: string, args: unknown, appState: unknown): Promise<{ text: string; isError: boolean }>;
  /** Connects to an MQTT broker and subscribes; every message goes to `onMessage`. */
  mqttConnect?(root: string, entry: RequestEntry, environmentId: string, onMessage: (m: MqttMessage) => void): Promise<MqttSession>;
  /** The SOAP operations of a WSDL (workspace file or URL), with sample envelopes. */
  soapOperations?(root: string, wsdl: string): Promise<SoapOperation[]>;
  /** The methods of a gRPC request: by reflection, or from its `.proto` files. */
  grpcSchema?(root: string, entry: RequestEntry, environmentId: string): Promise<GrpcSchema>;
  /** Listens to a request's event stream (SSE); every event goes to `onEvent`. */
  sseListen?(root: string, entry: RequestEntry, environmentId: string, onEvent: (event: SseEvent) => void): Promise<SseStream>;
  /** Opens a WebSocket for a request; every frame (sent, received, closed) goes to `onFrame`. */
  wsConnect?(root: string, entry: RequestEntry, environmentId: string, onFrame: (frame: WsFrame) => void): Promise<WsConnection>;
  /** The schema of a GraphQL endpoint: cached (`refresh` false) or asked again. */
  graphqlSchema?(root: string, entry: RequestEntry, environmentId: string, refresh: boolean): Promise<GraphqlSchema | null>;
  flowUsage?(root: string): Promise<Record<string, string[]>>;
  /** `datasets`: step path → data set for this run ("" = the request as it is). */
  runFlow?(root: string, id: string, environmentId: string, datasets?: Record<string, string>): Promise<FlowReport>;
  onFlowStep?(handler: (event: FlowStepEvent) => void): Promise<() => void>;
  /** Runs the flow once per data set of a step, all at once (one user per set). */
  /** The global history: what was sent, newest first. */
  historyAdd?(root: string, entry: HistoryEntry): Promise<void>;
  historyList?(root: string, query: string, limit: number): Promise<HistoryEntry[]>;
  historyClear?(root: string): Promise<void>;
  /** Desktop only: the workspace's plugins, and a new one from an example. */
  pluginsList?(root: string): Promise<PluginInfo[]>;
  pluginCreate?(root: string, name: string): Promise<string>;
  /** Desktop only: push notifications of a collection (B5.8). */
  pushState?(root: string, environmentId: string): Promise<PushState>;
  pushSubscribe?(root: string, environmentId: string, vapidKey: string | null): Promise<PushState>;
  pushFcmRegister?(root: string, environmentId: string): Promise<PushState>;
  pushListen?(root: string, environmentId: string): Promise<boolean>;
  /** Forgets the Web Push subscription, or the FCM registration of `fcmEnvironment`. */
  pushForget?(root: string, fcmEnvironment: string | null): Promise<void>;
  pushClear?(root: string): Promise<void>;
  pushSendTest?(root: string, payload: string): Promise<number>;
  onPush?(handler: (event: PushEvent) => void): Promise<() => void>;
  /** Desktop only: the capture proxy between an app and its API. */
  captureStart?(options: CaptureOptions): Promise<{ urls: string[] }>;
  captureStop?(): Promise<void>;
  onCaptureCall?(handler: (call: CapturedCall) => void): Promise<() => void>;
  captureSave?(root: string, calls: CapturedCall[], name: string): Promise<HarFlow>;
  /** Desktop only: picks a .har file. */
  pickHarFile?(): Promise<string | null>;
  /** A new folder with a HAR's API calls and a flow chaining them. */
  flowFromHar?(root: string, path: string, name?: string): Promise<HarFlow>;
  runFlowEach?(root: string, id: string, environmentId: string, datasets: Record<string, string>, step: string): Promise<EachRun[]>;
  /** Desktop only: the pulpo:// link to a request. */
  requestLink?(root: string, requestId: string): Promise<string>;
  /** Desktop only: reads a pulpo:// link and finds its workspace among `roots`. */
  resolveLink?(link: string, roots: string[]): Promise<LinkTarget>;
  /** Desktop only: links the app was started with, then links clicked while it runs. */
  onLinks?(handler: (links: string[]) => void): Promise<void>;
  /** Another window on a collection, and on one of its requests (desktop app only). */
  openWindow?(root: string, request: string | null, title: string): Promise<void>;
  /** Desktop only: git status, branches and the collection's changes since HEAD. */
  gitPanel?(root: string): Promise<GitPanel>;
  gitCommit?(root: string, message: string): Promise<string>;
  gitSwitch?(root: string, branch: string, create: boolean): Promise<void>;
  gitPull?(root: string): Promise<string>;
  gitPush?(root: string): Promise<string>;
  /** Desktop only (B6.6): git accounts and the one of each collection. */
  gitAccounts?(): Promise<GitAccount[]>;
  /** Desktop only: secrets of this collection kept under another folder (moved or copied). */
  secretsElsewhere?(root: string, candidates: string[]): Promise<{ from: string; names: string[] } | null>;
  secretsCopy?(root: string, from: string): Promise<string[]>;
  gitAccountAdd?(provider: GitProvider, host: string, token: string, email: string | null, gitUsername: string | null): Promise<GitAccount>;
  gitAccountRemove?(id: string): Promise<void>;
  gitAccountIdentity?(id: string, name: string, email: string): Promise<GitAccount>;
  gitCredentialManager?(): Promise<{ version: string; githubAccounts: string[] } | null>;
  gitAccountConnect?(provider: GitProvider, host: string, username: string | null): Promise<GitAccount>;
  gitDeviceAvailable?(): Promise<{ github: boolean; gitlab: boolean }>;
  gitDeviceStart?(provider: GitProvider, host: string): Promise<GitDeviceStart>;
  gitDevicePoll?(provider: GitProvider, host: string, deviceCode: string): Promise<{ state: "pending" | "slowDown" | "done"; account: GitAccount | null }>;
  gitWorkspaceAccount?(root: string): Promise<string | null>;
  gitSetWorkspaceAccount?(root: string, id: string | null): Promise<void>;
  gitAccountSuggest?(root: string): Promise<{ id: string; canPush: boolean | null; remote: string } | null>;
  gitShared?(id: string): Promise<GitShared>;
  gitAccountOwners?(id: string): Promise<string[]>;
  gitCreateRepo?(id: string, owner: string, name: string, priv: boolean): Promise<GitShared["repos"][number]>;
  gitConnect?(root: string, url: string, account: string | null, message: string): Promise<string>;
  gitAcceptInvitation?(id: string, invitation: number): Promise<void>;
  gitClone?(id: string, url: string, parent: string, name: string): Promise<string>;
  /** Desktop only: asks where to save and writes the text; false when cancelled. */
  saveTextFile?(defaultName: string, text: string): Promise<boolean>;
  /** Desktop only: picks a file to upload and returns its absolute path. */
  pickUploadFile?(): Promise<string | null>;
  /** Sends the request with its scripts; `entry` may contain unsaved edits. */
  run(root: string, entry: RequestEntry, environmentId: string | undefined, options?: RunOptions): Promise<RunReport>;
  /** Desktop only: rows of a CSV or JSON data file (relative paths are inside the workspace). */
  loadData?(root: string, path: string): Promise<DataRow[]>;
  pickDataFile?(): Promise<string | null>;
  /** Desktop only: saves a run report (HTML or JUnit) where the user picks. */
  saveRunReport?(name: string, reports: RunReport[], format: "html" | "junit"): Promise<string | null>;
  /** Desktop only: a load test; `onProgress` about once a second. */
  loadTest?(
    root: string,
    entries: RequestEntry[],
    environmentId: string | undefined,
    options: LoadOptions,
    onProgress: (progress: LoadProgress) => void,
  ): Promise<LoadSummary>;
  stopLoadTest?(): Promise<void>;
  /** Only in the browser preview: the values used to resolve requests (secrets included). */
  browserVariables?(environmentId: string): Record<string, string>;
}

const tauriBackend: WorkspaceBackend = {
  persistent: true,
  openWindow: (root, request, title) => invoke<void>("open_window", { root, request, title }),
  async pickFolder() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ directory: true, multiple: false, title: "Choose a workspace folder" });
    return typeof picked === "string" ? picked : null;
  },
  open: (root) => invoke<Workspace>("open_workspace", { root }),
  init: (root, name) => invoke<Workspace>("init_workspace", { root, name }),
  save: (root, entry) => invoke<void>("save_request", { root, entry }),
  createRequest: (root, folderId, name) => invoke<RequestEntry>("create_request", { root, folderId, name }),
  createFolder: (root, parentId, name) => invoke<string>("create_folder", { root, parentId, name }),
  deleteRequest: (root, id) => invoke<void>("delete_request", { root, id }),
  listEnvironments: (root) => invoke<Environment[]>("list_environments", { root }),
  saveEnvironment: (root, env) => invoke<void>("save_environment", { root, env }),
  createEnvironment: (root, name) => invoke<Environment>("create_environment", { root, name }),
  deleteEnvironment: (root, id) => invoke<void>("delete_environment", { root, id }),
  saveFolderAuth: (root, folderId, auth) => invoke<void>("save_folder_auth", { root, folderId, auth }),
  generateCode: (root, entry, environmentId, language, options) =>
    invoke<string>("generate_code", { root, entry, environmentId: environmentId || null, language, options }),
  queryJson: (body, language, expression) => invoke<unknown[]>("query_json", { body, language, expression }),
  listExamples: (root, requestId) => invoke<Example[]>("list_examples", { root, requestId }),
  saveExample: (root, requestId, example) => invoke<Example>("save_example", { root, requestId, example }),
  deleteExample: (root, requestId, id) => invoke<void>("delete_example", { root, requestId, id }),
  async saveResponse(response, suggestedName) {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const path = await save({ title: "Save the response", defaultPath: suggestedName });
    if (!path) return null;
    await invoke<void>("save_response", {
      path,
      text: response.bodyBase64 ? null : response.body,
      base64: response.bodyBase64 ?? null,
    });
    return path;
  },
  localValues: (root, environmentId) =>
    invoke<Record<string, string>>("local_values", { root, environmentId: environmentId || null }),
  folderMeta: (root, folderId) => invoke<FolderMeta>("folder_meta", { root, folderId }),
  saveFolderMeta: (root, folderId, meta) => invoke<void>("save_folder_meta", { root, folderId, meta }),
  folderScripts: (root, folderId) => invoke<Scripts>("folder_scripts", { root, folderId }),
  saveFolderScripts: (root, folderId, scripts) => invoke<void>("save_folder_scripts", { root, folderId, scripts }),
  renameNode: (root, id, name) => invoke<Organized>("rename_node", { root, id, name }),
  moveNode: (root, id, target, index) => invoke<Organized>("move_node", { root, id, target, index }),
  duplicateNode: (root, id) => invoke<Organized>("duplicate_node", { root, id }),
  deleteFolder: (root, id) => invoke<void>("delete_folder", { root, id }),
  listCertificates: (root) => invoke<ClientCertificate[]>("list_certificates", { root }),
  saveCertificates: (root, certificates) => invoke<void>("save_certificates", { root, certificates }),
  saveFolderSettings: (root, folderId, settings) => invoke<void>("save_folder_settings", { root, folderId, settings }),
  listCookies: (root, environmentId) => invoke<Cookie[]>("list_cookies", { root, environmentId: environmentId || null }),
  saveCookies: (root, environmentId, cookies) =>
    invoke<void>("save_cookies", { root, environmentId: environmentId || null, cookies }),
  run: (root, entry, environmentId, options) =>
    invoke<RunReport>("run_request", { root, entry, environmentId, options: options ?? null }),
  loadData: (root, path) => invoke<DataRow[]>("load_data", { root, path }),
  async pickDataFile() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      title: "Choose a data file (one row per iteration)",
      filters: [{ name: "CSV or JSON", extensions: ["csv", "json"] }],
    });
    return typeof picked === "string" ? picked : null;
  },
  async saveRunReport(name, reports, format) {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const path = await save({
      title: format === "html" ? "Save the HTML report" : "Save the JUnit report",
      defaultPath: format === "html" ? "pulpo-report.html" : "pulpo-junit.xml",
    });
    if (!path) return null;
    const text = await invoke<string>("run_report", { name, reports, format });
    await invoke<void>("save_response", { path, text, base64: null });
    return path;
  },
  async loadTest(root, entries, environmentId, options, onProgress) {
    const { listen } = await import("@tauri-apps/api/event");
    const stop = await listen<LoadProgress>("load-progress", (event) => onProgress(event.payload));
    try {
      return await invoke<LoadSummary>("load_test", { root, entries, environmentId: environmentId || null, options });
    } finally {
      stop();
    }
  },
  stopLoadTest: () => invoke<void>("stop_load_test"),
  importInto: (root, folderId, source) => invoke<ImportSummary>("import_into", { root, folderId, ...source }),
  chainToFlow: (root, folderId, environmentId, run, name) =>
    invoke<[string, string]>("chain_to_flow", { root, folderId, environmentId: environmentId || null, run, name }),
  scanContracts: (root) => invoke<Contract[]>("scan_contracts", { root }),
  openapiCheck: (text) => invoke<OpenApiCheck>("openapi_check", { text }),
  openLink: (url) => invoke<void>("open_link", { url }),
  contractRead: (root, contract) => invoke<string>("contract_read", { root, contract }),
  contractSave: (root, contract, text) => invoke<void>("contract_save", { root, contract, text }),
  syncStatus: (root) => invoke<({ Ok: Drift } | { Err: string })[]>("sync_status", { root }),
  syncLink: (root, folderId, contract) => invoke<Drift>("sync_link", { root, folderId, contract }),
  syncImport: (root, contract) => invoke<ImportSummary>("sync_import", { root, contract }),
  syncApply: (root, folderId, selection) => invoke("sync_apply", { root, folderId, selection }),
  listFlows: (root) => invoke<Flow[]>("list_flows", { root }),
  flowPlan: (root, id) => invoke<FlowPlanNode[]>("flow_plan", { root, id }),
  flowYaml: (root, id) => invoke<string>("flow_yaml", { root, id }),
  saveFlowYaml: (root, id, yaml) => invoke<Flow>("save_flow_yaml", { root, id, yaml }),
  createFlow: (root, name) => invoke<Flow>("create_flow", { root, name }),
  deleteFlow: (root, id) => invoke<void>("delete_flow", { root, id }),
  addFlowStep: (root, flowId, requestId) => invoke<Flow>("add_flow_step", { root, flowId, requestId }),
  moveFlowStep: (root, flowId, from, to) => invoke<Flow>("move_flow_step", { root, flowId, from, to }),
  setFlowStepDataset: (root, flowId, index, dataset) =>
    invoke<Flow>("set_flow_step_dataset", { root, flowId, index, dataset: dataset || null }),
  graphqlSchema: (root, entry, environmentId, refresh) =>
    invoke<GraphqlSchema | null>("graphql_schema", { root, entry, environmentId: environmentId || null, refresh }),
  soapOperations: (root, wsdl) => invoke<SoapOperation[]>("soap_operations", { root, wsdl }),
  mockRoutes: (root, folder) => invoke<MockRoute[]>("mock_routes", { root, folder }),
  mockStart: (root, folder, port) => invoke<{ url: string; folder: string }>("mock_start", { root, folder, port }),
  mockStop: () => invoke<void>("mock_stop"),
  mockStatus: () => invoke<{ url: string; folder: string } | null>("mock_status"),
  liveStart: (root) => invoke<void>("live_start", { root }),
  liveStop: () => invoke<void>("live_stop"),
  liveUpdate: (root, state) => invoke<void>("live_update", { root, state }),
  async onLiveAction(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<LiveAction>("live-action", (event) => handler(event.payload));
  },
  mcpCommand: (root) => invoke<{ command: string; args: string[] }>("mcp_command", { root }),
  chatKeyStatus: (provider) => invoke<boolean>("chat_key_status", { provider }),
  chatSetKey: (provider, key) => invoke<void>("chat_set_key", { provider, key }),
  chatConnections: () => invoke<AiConnection[]>("chat_connections"),
  chatSaveConnections: (connections) => invoke<void>("chat_save_connections", { connections }),
  chatWorkspaceConnection: (root) => invoke<string | null>("chat_workspace_connection", { root }),
  chatSetWorkspaceConnection: (root, id) => invoke<void>("chat_set_workspace_connection", { root, id }),
  chatComplete: (provider, context, messages) => invoke<ChatMessage>("chat_complete", { provider, context, messages }),
  chatTool: (root, name, args, appState) =>
    invoke<{ text: string; isError: boolean }>("chat_tool", { root, name, arguments: args, appState }),
  async onMockHit(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<MockHit>("mock-hit", (event) => handler(event.payload));
  },
  async mqttConnect(root, entry, environmentId, onMessage) {
    const { listen } = await import("@tauri-apps/api/event");
    let id: string | null = null;
    const early: { id: string; message: MqttMessage }[] = [];
    const deliver = (m: MqttMessage) => {
      onMessage(m);
      if (m.direction === "error" || (m.direction === "info" && /^(Disconnected|Closed)/.test(m.payload))) unlisten();
    };
    const unlisten = await listen<{ id: string; message: MqttMessage }>("mqtt-message", (e) => {
      if (id === null) early.push(e.payload);
      else if (e.payload.id === id) deliver(e.payload.message);
    });
    try {
      id = await invoke<string>("mqtt_connect", { root, entry, environmentId: environmentId || null });
    } catch (e) {
      unlisten();
      throw e;
    }
    for (const e of early) if (e.id === id) deliver(e.message);
    const session = id;
    return {
      publish: (topic, payload, qos, retain) => invoke<void>("mqtt_publish", { id: session, topic, payload, qos, retain }),
      close: () => invoke<void>("mqtt_close", { id: session }),
    };
  },
  grpcSchema: (root, entry, environmentId) =>
    invoke<GrpcSchema>("grpc_schema", { root, entry, environmentId: environmentId || null }),
  async sseListen(root, entry, environmentId, onEvent) {
    const { listen } = await import("@tauri-apps/api/event");
    let id: string | null = null;
    const early: { id: string; event: SseEvent }[] = [];
    const deliver = (event: SseEvent) => {
      onEvent(event);
      if (event.event === "error" || (event.event === "info" && !event.data.startsWith("Listening"))) unlisten();
    };
    const unlisten = await listen<{ id: string; event: SseEvent }>("sse-event", (e) => {
      if (id === null) early.push(e.payload);
      else if (e.payload.id === id) deliver(e.payload.event);
    });
    try {
      id = await invoke<string>("sse_listen", { root, entry, environmentId: environmentId || null });
    } catch (e) {
      unlisten();
      throw e;
    }
    for (const e of early) if (e.id === id) deliver(e.event);
    const stream = id;
    return { stop: () => invoke<void>("sse_stop", { id: stream }) };
  },
  async wsConnect(root, entry, environmentId, onFrame) {
    const { listen } = await import("@tauri-apps/api/event");
    // Frames can arrive before the id does: keep them until it is known.
    let id: string | null = null;
    const early: { id: string; frame: WsFrame }[] = [];
    const deliver = (frame: WsFrame) => {
      onFrame(frame);
      if (frame.direction === "error" || (frame.direction === "info" && frame.text.startsWith("Closed"))) unlisten();
    };
    const unlisten = await listen<{ id: string; frame: WsFrame }>("ws-frame", (event) => {
      if (id === null) early.push(event.payload);
      else if (event.payload.id === id) deliver(event.payload.frame);
    });
    try {
      id = await invoke<string>("ws_connect", { root, entry, environmentId: environmentId || null });
    } catch (e) {
      unlisten();
      throw e;
    }
    for (const e of early) if (e.id === id) deliver(e.frame);
    const connection = id;
    return {
      send: (text) => invoke<void>("ws_send", { id: connection, text }),
      close: () => invoke<void>("ws_close", { id: connection }),
    };
  },
  flowUsage: (root) => invoke<Record<string, string[]>>("flow_usage", { root }),
  runFlow: (root, id, environmentId, datasets) =>
    invoke<FlowReport>("run_flow", { root, id, environmentId: environmentId || null, datasets: datasets ?? null }),
  historyAdd: (root, entry) => invoke<void>("history_add", { root, entry }),
  historyList: (root, query, limit) => invoke<HistoryEntry[]>("history_list", { root, query, limit }),
  historyClear: (root) => invoke<void>("history_clear", { root }),
  pluginsList: (root) => invoke<PluginInfo[]>("plugins_list", { root }),
  pluginCreate: (root, name) => invoke<string>("plugin_create", { root, name }),
  pushState: (root, environmentId) => invoke<PushState>("push_state_of", { root, environmentId: environmentId || null }),
  pushSubscribe: (root, environmentId, vapidKey) =>
    invoke<PushState>("push_subscribe", { root, environmentId: environmentId || null, vapidKey }),
  pushFcmRegister: (root, environmentId) => invoke<PushState>("push_fcm_register", { root, environmentId }),
  pushListen: (root, environmentId) => invoke<boolean>("push_listen", { root, environmentId: environmentId || null }),
  pushForget: (root, fcmEnvironment) => invoke<void>("push_forget", { root, fcmEnvironment }),
  pushClear: (root) => invoke<void>("push_clear", { root }),
  licenseState: () => invoke<LicenseState>("license_state"),
  licenseAdd: (key) => invoke<License>("license_add", { key }),
  licenseRemove: () => invoke<void>("license_remove"),
  updateCheck: () => invoke<UpdateInfo | null>("update_check"),
  updateInstall: () => invoke<void>("update_install"),
  async onUpdateProgress(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<{ downloaded: number; total: number | null }>("update-progress", (event) => handler(event.payload));
  },
  pushSendTest: (root, payload) => invoke<number>("push_send_test", { root, payload }),
  async onPush(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<PushEvent>("push", (event) => handler(event.payload));
  },
  captureStart: (options) => invoke<{ urls: string[] }>("capture_start", { options }),
  captureStop: () => invoke<void>("capture_stop"),
  async onCaptureCall(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<CapturedCall>("capture-call", (event) => handler(event.payload));
  },
  captureSave: (root, calls, name) => invoke<HarFlow>("capture_save", { root, calls, name }),
  async pickHarFile() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      title: "Choose a HAR capture (DevTools → Network → Save all as HAR)",
      filters: [{ name: "HAR", extensions: ["har", "json"] }],
    });
    return typeof picked === "string" ? picked : null;
  },
  flowFromHar: (root, path, name) => invoke<HarFlow>("flow_from_har", { root, path, name: name ?? null, folder: null }),
  runFlowEach: (root, id, environmentId, datasets, step) =>
    invoke<EachRun[]>("run_flow_each", { root, id, environmentId: environmentId || null, datasets, step }),
  async onFlowStep(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    return listen<FlowStepEvent>("flow-step", (event) => handler(event.payload));
  },
  requestLink: (root, requestId) => invoke<string>("request_link", { root, requestId }),
  resolveLink: (link, roots) => invoke<LinkTarget>("resolve_link", { link, roots }),
  async onLinks(handler) {
    const { listen } = await import("@tauri-apps/api/event");
    await listen<string[]>("pulpo-link", (event) => handler(event.payload));
    const startup = await invoke<string[]>("startup_links");
    if (startup.length) handler(startup);
  },
  gitPanel: (root) => invoke<GitPanel>("git_panel", { root }),
  gitCommit: (root, message) => invoke<string>("git_commit", { root, message }),
  gitSwitch: (root, branch, create) => invoke<void>("git_switch", { root, branch, create }),
  gitPull: (root) => invoke<string>("git_pull", { root }),
  gitPush: (root) => invoke<string>("git_push", { root }),
  gitAccounts: () => invoke<GitAccount[]>("git_accounts"),
  secretsElsewhere: (root, candidates) => invoke<{ from: string; names: string[] } | null>("secrets_elsewhere", { root, candidates }),
  secretsCopy: (root, from) => invoke<string[]>("secrets_copy", { root, from }),
  gitAccountAdd: (provider, host, token, email, gitUsername) =>
    invoke<GitAccount>("git_account_add", { provider, host, token, email, gitUsername }),
  gitAccountRemove: (id) => invoke<void>("git_account_remove", { id }),
  gitAccountIdentity: (id, name, email) => invoke<GitAccount>("git_account_identity", { id, name, email }),
  gitCredentialManager: () => invoke<{ version: string; githubAccounts: string[] } | null>("git_credential_manager"),
  gitAccountConnect: (provider, host, username) => invoke<GitAccount>("git_account_connect", { provider, host, username }),
  gitDeviceAvailable: () => invoke<{ github: boolean; gitlab: boolean }>("git_device_available"),
  gitDeviceStart: (provider, host) => invoke<GitDeviceStart>("git_device_start", { provider, host }),
  gitDevicePoll: (provider, host, deviceCode) =>
    invoke<{ state: "pending" | "slowDown" | "done"; account: GitAccount | null }>("git_device_poll", { provider, host, deviceCode }),
  gitWorkspaceAccount: (root) => invoke<string | null>("git_workspace_account", { root }),
  gitSetWorkspaceAccount: (root, id) => invoke<void>("git_set_workspace_account", { root, id }),
  gitAccountSuggest: (root) => invoke<{ id: string; canPush: boolean | null; remote: string } | null>("git_account_suggest", { root }),
  gitShared: (id) => invoke<GitShared>("git_shared", { id }),
  gitAccountOwners: (id) => invoke<string[]>("git_account_owners", { id }),
  gitCreateRepo: (id, owner, name, priv) => invoke<GitShared["repos"][number]>("git_create_repo", { id, owner, name, private: priv }),
  gitConnect: (root, url, account, message) => invoke<string>("git_connect", { root, url, account, message }),
  gitAcceptInvitation: (id, invitation) => invoke<void>("git_accept_invitation", { id, invitation }),
  gitClone: (id, url, parent, name) => invoke<string>("git_clone", { id, url, parent, name }),
  exportCollection: (root, folderId, format) => invoke<Exported>("export_collection", { root, folderId, format }),
  exportEnvironment: (root, environmentId) => invoke<Exported>("export_environment", { root, environmentId }),
  async saveTextFile(defaultName, text) {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const path = await save({ defaultPath: defaultName, title: "Export" });
    if (!path) return false;
    await invoke("write_text_file", { path, text });
    return true;
  },
  async pickImportFile() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      title: "Import a collection, environment, OpenAPI document, HAR, .http or curl file (for Bruno, its bruno.json)",
      filters: [
        {
          name: "Collections and specs",
          extensions: ["json", "yaml", "yml", "har", "http", "rest", "txt", "sh"],
        },
      ],
    });
    return typeof picked === "string" ? picked : null;
  },
  async pickUploadFile() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ multiple: false, title: "Choose a file inside the workspace" });
    return typeof picked === "string" ? picked : null;
  },
};

/** A picked absolute path as a workspace-relative one, or null when it is outside the
 * workspace (pulpo-core refuses to send those). */
export function toWorkspacePath(root: string, absolute: string): string | null {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const base = norm(root);
  const path = norm(absolute);
  const windows = /^[a-z]:\//i.test(base);
  const same = (a: string, b: string) => (windows ? a.toLowerCase() === b.toLowerCase() : a === b);
  if (!same(path.slice(0, base.length + 1), `${base}/`)) return null;
  const relative = path.slice(base.length + 1);
  return relative && !relative.split("/").includes("..") ? relative : null;
}

function slugify(name: string): string {
  const slug = name
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return slug || "untitled";
}

/** `Type` and `Type.field` names of an introspection result (as pulpo-core's `names_of`). */
function schemaNames(introspection: string): Set<string> {
  const out = new Set<string>();
  const types = (JSON.parse(introspection).__schema?.types ?? []) as {
    name: string;
    fields?: { name: string }[] | null;
    inputFields?: { name: string }[] | null;
    enumValues?: { name: string }[] | null;
  }[];
  for (const t of types) {
    if (t.name.startsWith("__")) continue;
    out.add(t.name);
    for (const f of [...(t.fields ?? []), ...(t.inputFields ?? []), ...(t.enumValues ?? [])]) out.add(`${t.name}.${f.name}`);
  }
  return out;
}

const previewHistory: HistoryEntry[] = [];

function memoryBackend(): WorkspaceBackend {
  // The browser preview keeps schemas for this session only.
  const graphqlCache = new Map<string, GraphqlSchema>();
  let workspace = sampleWorkspace();
  const environments: Environment[] = sampleEnvironments();
  const secrets = new Map<string, string>();
  const secretKey = (envId: string, name: string) => `${envId}|${name}`;
  // The browser keeps real cookies itself; this jar only lets the panel be tried out.
  const jars = new Map<string, Cookie[]>();
  let certificates: ClientCertificate[] = [];
  const folderScripts = new Map<string, Scripts>();
  const examples = new Map<string, Example[]>();

  function folderNode(id: string): Extract<TreeNode, { type: "folder" }> {
    let found: Extract<TreeNode, { type: "folder" }> | null = null;
    const walk = (nodes: TreeNode[]) =>
      nodes.forEach((n) => {
        if (n.type !== "folder") return;
        if (n.id === id) found = n;
        else walk(n.children);
      });
    walk(workspace.tree);
    if (!found) throw { kind: "invalidPath", message: id } satisfies CollectionError;
    return found;
  }

  function childrenOf(folderId: string): TreeNode[] {
    if (!folderId) return workspace.tree;
    const find = (nodes: TreeNode[]): TreeNode[] | null => {
      for (const node of nodes) {
        if (node.type !== "folder") continue;
        if (node.id === folderId) return node.children;
        const found = find(node.children);
        if (found) return found;
      }
      return null;
    };
    const children = find(workspace.tree);
    if (!children) throw { kind: "invalidPath", message: folderId } satisfies CollectionError;
    return children;
  }

  function nextOrder(nodes: TreeNode[]): string {
    const max = Math.max(0, ...nodes.map((n) => parseInt(n.id.split("/").pop() ?? "", 10) || 0));
    return String(max + 1).padStart(2, "0");
  }

  const prefix = (folderId: string) => (folderId ? `${folderId}/` : "");

  // Organizing works like pulpo-core, simplified: after each change every id is rebuilt
  // from the node's position and slug, and the ids that changed are reported.
  const slugOverride = new Map<TreeNode, string>();
  const slugOf = (node: TreeNode) =>
    slugOverride.get(node) ??
    (node.id.split("/").pop() ?? "").replace(/\.pulpo\.yaml$/, "").replace(/^\d+-/, "");

  function reid(nodes: TreeNode[], parent: string, renamed: [string, string][]) {
    nodes.forEach((node, i) => {
      const stem = `${String(i + 1).padStart(2, "0")}-${slugOf(node)}`;
      const id = `${parent}${stem}${node.type === "request" ? ".pulpo.yaml" : ""}`;
      if (node.id && node.id !== id) renamed.push([node.id, id]);
      node.id = id;
      if (node.type === "folder") reid(node.children, `${id}/`, renamed);
    });
  }

  function rebuild(node: TreeNode): Organized {
    const renamed: [string, string][] = [];
    reid(workspace.tree, "", renamed);
    slugOverride.clear();
    return { id: node.id, renamed };
  }

  function locate(id: string): { list: TreeNode[]; index: number; node: TreeNode } {
    const parent = id.includes("/") ? id.slice(0, id.lastIndexOf("/")) : "";
    const list = childrenOf(parent);
    const index = list.findIndex((n) => n.id === id);
    if (index < 0) throw { kind: "invalidPath", message: id } satisfies CollectionError;
    return { list, index, node: list[index] };
  }

  function clearIds(node: TreeNode) {
    node.id = "";
    if (node.type === "folder") node.children.forEach(clearIds);
  }

  return {
    persistent: false,
    // The preview keeps its history in memory, like everything else.
    async historyAdd(_root, entry) {
      previewHistory.push(entry);
      if (previewHistory.length > 1000) previewHistory.shift();
    },
    async historyList(_root, query, limit) {
      const words = query.toLowerCase().split(/\s+/).filter(Boolean);
      const found = [...previewHistory]
        .reverse()
        .filter((e) => {
          const text = `${e.name} ${e.url} ${e.method} ${e.status ?? ""} ${e.environment} ${e.requestId}`.toLowerCase();
          return words.every((w) => text.includes(w));
        });
      return limit > 0 ? found.slice(0, limit) : found;
    },
    async historyClear() {
      previewHistory.length = 0;
    },
    pickFolder: async () => null,
    open: async () => clone(workspace),
    init: async () => clone(workspace),
    async save(_root, entry) {
      const replace = (nodes: TreeNode[]): boolean =>
        nodes.some((node, i) => {
          if (node.type === "request" && node.id === entry.id) {
            nodes[i] = { type: "request", ...clone(entry) };
            return true;
          }
          return node.type === "folder" && replace(node.children);
        });
      replace(workspace.tree);
    },
    async createRequest(_root, folderId, name) {
      const children = childrenOf(folderId);
      const entry: RequestEntry = {
        id: `${prefix(folderId)}${nextOrder(children)}-${slugify(name)}.pulpo.yaml`,
        name,
        protocol: "http",
        request: { method: "GET", url: "https://", headers: [], body: null, disabledParams: [], pathParams: [] },
        scripts: { pre: "", test: "" },
      };
      children.push({ type: "request", ...clone(entry) });
      return entry;
    },
    async createFolder(_root, parentId, name) {
      const children = childrenOf(parentId);
      const id = `${prefix(parentId)}${nextOrder(children)}-${slugify(name)}`;
      children.push({ type: "folder", id, name, children: [] });
      return id;
    },
    async deleteRequest(_root, id) {
      const remove = (nodes: TreeNode[]): boolean => {
        const index = nodes.findIndex((n) => n.type === "request" && n.id === id);
        if (index >= 0) {
          nodes.splice(index, 1);
          return true;
        }
        return nodes.some((n) => n.type === "folder" && remove(n.children));
      };
      remove(workspace.tree);
    },
    async listEnvironments() {
      return clone(environments).map((env) => ({
        ...env,
        variables: env.variables.map((v) =>
          v.secret ? { ...v, value: "", hasValue: secrets.has(secretKey(env.id, v.name)) } : { ...v, hasValue: true },
        ),
      }));
    },
    async saveEnvironment(_root, env) {
      for (const v of env.variables) {
        if (v.secret && v.value) secrets.set(secretKey(env.id, v.name), v.value);
      }
      const index = environments.findIndex((e) => e.id === env.id);
      const stored = { ...clone(env), variables: env.variables.map((v) => ({ ...v, value: v.secret ? "" : v.value })) };
      if (index >= 0) environments[index] = stored;
      else environments.push(stored);
    },
    async createEnvironment(_root, name) {
      let id = `environments/${slugify(name)}.yaml`;
      for (let n = 2; environments.some((e) => e.id === id); n++) id = `environments/${slugify(name)}-${n}.yaml`;
      const env: Environment = { id, name, variables: [] };
      environments.push(clone(env));
      return env;
    },
    async deleteEnvironment(_root, id) {
      const index = environments.findIndex((e) => e.id === id);
      if (index >= 0) environments.splice(index, 1);
    },
    async listExamples(_root, requestId) {
      return clone(examples.get(requestId) ?? []);
    },
    async saveExample(_root, requestId, example) {
      const list = examples.get(requestId) ?? [];
      const saved = { ...clone(example), id: example.id || `${String(list.length + 1).padStart(2, "0")}-${slugify(example.name)}` };
      const index = list.findIndex((e) => e.id === saved.id);
      if (index >= 0) list[index] = saved;
      else list.push(saved);
      examples.set(requestId, list);
      return clone(saved);
    },
    async deleteExample(_root, requestId, id) {
      examples.set(requestId, (examples.get(requestId) ?? []).filter((e) => e.id !== id));
    },
    // The preview has no Rust: a small JSONPath subset, and jq only in the app.
    async queryJson(body, language, expression) {
      if (language === "jq") throw new Error("jq runs in the desktop app (the browser preview has JSONPath only)");
      return previewJsonPath(JSON.parse(body), expression);
    },
    // The browser downloads it to its download folder.
    async saveResponse(response, suggestedName) {
      const data = response.bodyBase64 ? base64ToBytes(response.bodyBase64) : response.body;
      const url = URL.createObjectURL(new Blob([data]));
      const link = Object.assign(document.createElement("a"), { href: url, download: suggestedName });
      link.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      return suggestedName;
    },
    // pulpo-core generates code in the desktop app; the preview only has a plain curl.
    async generateCode(_root, entry, _environmentId, language) {
      if (language !== "curl") return `// ${CODE_LANGUAGES[language]}: code generation runs in the desktop app.`;
      return previewCurl(workspace, entry);
    },
    // Scripts only run in the desktop app, so nothing sets local values here.
    async localValues() {
      return {};
    },
    async folderMeta(_root, folderId) {
      const source = folderId ? folderNode(folderId) : workspace;
      return clone({
        name: source.name,
        headers: source.headers ?? [],
        auth: source.auth ?? null,
        settings: source.settings ?? {},
      });
    },
    async saveFolderMeta(_root, folderId, meta) {
      const target = folderId ? folderNode(folderId) : workspace;
      target.headers = clone(meta.headers);
      target.auth = clone(meta.auth);
      target.settings = clone(meta.settings);
    },
    async folderScripts(_root, folderId) {
      return clone(folderScripts.get(folderId) ?? { pre: "", test: "" });
    },
    async saveFolderScripts(_root, folderId, scripts) {
      folderScripts.set(folderId, clone(scripts));
    },
    async renameNode(_root, id, name) {
      const { node } = locate(id);
      node.name = name.trim();
      slugOverride.set(node, slugify(node.name));
      return rebuild(node);
    },
    async moveNode(_root, id, target, index) {
      const { list, index: from, node } = locate(id);
      if (node.type === "folder" && (target === id || target.startsWith(`${id}/`))) {
        throw { kind: "invalidPath", message: "a folder cannot go inside itself" } satisfies CollectionError;
      }
      list.splice(from, 1);
      const into = childrenOf(target);
      into.splice(Math.min(index, into.length), 0, node);
      return rebuild(node);
    },
    async duplicateNode(_root, id) {
      const { list, index, node } = locate(id);
      const copy = clone(node);
      copy.name = `${node.name} copy`;
      clearIds(copy);
      slugOverride.set(copy, slugify(copy.name));
      list.splice(index + 1, 0, copy);
      return rebuild(copy);
    },
    async deleteFolder(_root, id) {
      const { list, index, node } = locate(id);
      if (node.type !== "folder") throw { kind: "invalidPath", message: `${id} is not a folder` } satisfies CollectionError;
      list.splice(index, 1);
    },
    async listCertificates() {
      return clone(certificates);
    },
    async saveCertificates(_root, list) {
      certificates = clone(list);
    },
    async saveFolderSettings(_root, folderId, settings) {
      if (!folderId) {
        workspace.settings = clone(settings);
        return;
      }
      const find = (nodes: TreeNode[]): boolean =>
        nodes.some((node) => {
          if (node.type !== "folder") return false;
          if (node.id === folderId) {
            node.settings = clone(settings);
            return true;
          }
          return find(node.children);
        });
      if (!find(workspace.tree)) throw { kind: "invalidPath", message: folderId } satisfies CollectionError;
    },
    async listCookies(_root, environmentId) {
      return clone(jars.get(environmentId) ?? []);
    },
    async saveCookies(_root, environmentId, cookies) {
      jars.set(environmentId, clone(cookies));
    },
    async saveFolderAuth(_root, folderId, auth) {
      if (!folderId) {
        workspace.auth = clone(auth);
        return;
      }
      const find = (nodes: TreeNode[]): boolean =>
        nodes.some((node) => {
          if (node.type !== "folder") return false;
          if (node.id === folderId) {
            node.auth = clone(auth);
            return true;
          }
          return find(node.children);
        });
      if (!find(workspace.tree)) throw { kind: "invalidPath", message: folderId } satisfies CollectionError;
    },
    async run(_root, sent, environmentId, given) {
      let entry = sent;
      let options = given;
      const report: RunReport = {
        id: entry.id,
        name: entry.name,
        response: null,
        error: null,
        tests: [],
        logs: [],
        scriptErrors: [],
        iteration: options?.iteration ?? 0,
        attempts: 1,
      };
      if (options?.dataset) {
        try {
          const vars = { ...(environmentId ? this.browserVariables!(environmentId) : {}), ...(options.data ?? {}) };
          const applied = withDataset(entry, options.dataset, vars);
          entry = applied.entry;
          report.name = entry.name;
          options = { ...options, data: { ...(options.data ?? {}), ...applied.fields } };
        } catch (e) {
          report.error = { kind: "other", message: String(e) };
          return report;
        }
      }
      if (/^\s*grpcs?:\/\//i.test(entry.request.url)) {
        report.error = { kind: "other", message: "gRPC calls are made by the desktop app; a browser can only speak gRPC-Web." };
        return report;
      }
      const hasScripts = !!(entry.scripts.pre.trim() || entry.scripts.test.trim());
      if (hasScripts) report.scriptErrors.push("Scripts run in the desktop app; the browser preview only sends the request.");
      try {
        const auth = entry.request.auth ?? inheritedAuth(workspace, entry.id).auth;
        const timeoutMs = entry.request.settings?.timeoutMs ?? inheritedSettings(workspace, entry.id).timeoutMs.value;
        const headers = effectiveHeaders(workspace, entry);
        report.response = await sendHttp({ ...entry.request, auth, headers, settings: { timeoutMs } }, {
          environmentId,
          // Iteration data wins over the environment, as in pulpo-core.
          browserVars: { ...(environmentId ? this.browserVariables!(environmentId) : {}), ...(options?.data ?? {}) },
        });
      } catch (e) {
        report.error = asSendError(e);
      }
      return report;
    },
    async mqttConnect(_root, entry, environmentId, onMessage) {
      const vars = environmentId ? this.browserVariables!(environmentId) : {};
      const missing = new Set<string>();
      const r = (t: string) => resolveText(t, vars, missing);
      const url = r(entry.request.url);
      const target = entry.request.mqtt ?? {};
      const username = r(target.username ?? "");
      const password = r(target.password ?? "");
      const topics = (target.subscribe ?? []).map(r).filter(Boolean);
      if (missing.size) throw `unresolved variables: ${[...missing].sort().join(", ")}`;
      if (!/^wss?:\/\//i.test(url)) {
        throw "The browser preview reaches brokers over WebSocket only (ws:// or wss://); mqtt:// and mqtts:// work in the desktop app.";
      }
      const mqtt = await import("./mqtt");
      const started = performance.now();
      const at = () => Math.round(performance.now() - started);
      const socket = new WebSocket(url, ["mqtt"]);
      socket.binaryType = "arraybuffer";
      await new Promise<void>((resolve, reject) => {
        socket.onopen = () => resolve();
        socket.onerror = () => reject(`could not connect to ${url}`);
      });
      const reader = new mqtt.MqttReader();
      const qos = target.qos ?? 0;
      let nextId = 1;
      let ready: (() => void) | null = null;
      let failed: ((e: string) => void) | null = null;
      const acked = new Promise<void>((resolve, reject) => {
        ready = resolve;
        failed = reject;
      });
      socket.onmessage = (event) => {
        for (const p of reader.feed(new Uint8Array(event.data as ArrayBuffer))) {
          if (p.kind === "connack") {
            if (p.code !== 0) {
              // A refused attempt ends here, quietly: its close is not part of the next one.
              socket.onclose = null;
              socket.close();
              failed?.(`the broker refused the connection: ${mqtt.CONNACK_REASONS[p.code] ?? "refused"}`);
            }
            else if (topics.length) socket.send(mqtt.subscribePacket(nextId++, topics, qos));
            else ready?.();
          } else if (p.kind === "suback") {
            ready?.();
          } else if (p.kind === "publish") {
            if (p.id !== null) socket.send(mqtt.pubackPacket(p.id));
            onMessage({ direction: "received", topic: p.topic, payload: p.payload, qos: p.qos, retain: p.retain, atMs: at() });
          }
        }
      };
      socket.onclose = () => onMessage({ direction: "info", topic: "", payload: "Closed", atMs: at() });
      const clientId = r(target.clientId ?? "") || `pulpo-${Math.random().toString(16).slice(2, 10)}`;
      socket.send(mqtt.connectPacket(clientId, username, password));
      await acked;
      onMessage({ direction: "info", topic: "", payload: `Connected to ${url}`, atMs: at() });
      if (topics.length) onMessage({ direction: "info", topic: "", payload: `Subscribed to ${topics.join(", ")}`, atMs: at() });
      const ping = setInterval(() => socket.readyState === WebSocket.OPEN && socket.send(mqtt.PINGREQ), 15000);
      return {
        async publish(topic, payload, q, retain) {
          const t = resolveText(topic, vars, missing);
          const body = resolveText(payload, vars, missing);
          if (missing.size) throw `unresolved variables: ${[...missing].sort().join(", ")}`;
          socket.send(mqtt.publishPacket(nextId++, t, body, q, retain));
          onMessage({ direction: "sent", topic: t, payload: body, qos: q, retain, atMs: at() });
        },
        async close() {
          clearInterval(ping);
          if (socket.readyState === WebSocket.OPEN) socket.send(mqtt.DISCONNECT);
          socket.close();
        },
      };
    },
    async sseListen(_root, entry, environmentId, onEvent) {
      const vars = environmentId ? this.browserVariables!(environmentId) : {};
      const missing = new Set<string>();
      const url = resolveText(entry.request.url, vars, missing);
      const headers = new Headers();
      for (const h of effectiveHeaders(workspace, entry)) {
        if (h.enabled && h.name.trim()) headers.append(h.name.trim(), resolveText(h.value, vars, missing));
      }
      const auth = entry.request.auth ?? inheritedAuth(workspace, entry.id).auth;
      if (auth?.type === "bearer") headers.set("authorization", `Bearer ${resolveText(auth.token, vars, missing)}`);
      const body = entry.request.body ? resolveText(entry.request.body, vars, missing) : undefined;
      if (missing.size) throw `unresolved variables: ${[...missing].sort().join(", ")}`;
      const controller = new AbortController();
      const started = performance.now();
      const at = () => Math.round(performance.now() - started);
      let response: Response;
      try {
        response = await fetch(url, {
          method: entry.request.method,
          headers,
          body: ["GET", "HEAD"].includes(entry.request.method) ? undefined : body,
          signal: controller.signal,
        });
      } catch (e) {
        throw `could not connect: ${e}. In the browser preview, CORS can block it; the desktop app has no such limit.`;
      }
      const kind = response.headers.get("content-type") ?? "";
      if (!response.ok || !kind.includes("text/event-stream")) {
        throw `${response.status} ${response.statusText}: not an event stream (${kind || "no Content-Type"})`;
      }
      onEvent({ event: "info", data: `Listening to ${url}`, atMs: at() });
      const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
      const parser = new SseParser();
      let stopped = false;
      void (async () => {
        try {
          for (;;) {
            const { value, done } = await reader.read();
            if (done) {
              if (!stopped) onEvent({ event: "info", data: "The server ended the stream", atMs: at() });
              break;
            }
            for (const e of parser.feed(value)) onEvent({ ...e, atMs: at() });
          }
        } catch (e) {
          if (!stopped) onEvent({ event: "error", data: String(e), atMs: at() });
        }
      })();
      return {
        async stop() {
          stopped = true;
          controller.abort();
          onEvent({ event: "info", data: "Stopped", atMs: at() });
        },
      };
    },
    async wsConnect(_root, entry, environmentId, onFrame) {
      const vars = environmentId ? this.browserVariables!(environmentId) : {};
      const missing = new Set<string>();
      const url = resolveText(entry.request.url, vars, missing);
      if (missing.size) throw `unresolved variables: ${[...missing].sort().join(", ")}`;
      const started = performance.now();
      const at = () => Math.round(performance.now() - started);
      const auth = entry.request.auth ?? inheritedAuth(workspace, entry.id).auth;
      const all = effectiveHeaders(workspace, entry).filter((h) => h.enabled && h.name.trim());
      // The one handshake header a browser can send: the subprotocols.
      const isProtocol = (h: { name: string }) => h.name.trim().toLowerCase() === "sec-websocket-protocol";
      const protocols = all
        .filter(isProtocol)
        .flatMap((h) => h.value.split(","))
        .map((p) => p.trim())
        .filter(Boolean);
      const headers = all.filter((h) => !isProtocol(h));
      const socket = protocols.length ? new WebSocket(url, protocols) : new WebSocket(url);
      await new Promise<void>((resolve, reject) => {
        socket.onopen = () => resolve();
        socket.onerror = () => reject(`could not connect to ${url}`);
      });
      onFrame({ direction: "info", text: `Connected to ${url}${socket.protocol ? ` · protocol ${socket.protocol}` : ""}`, atMs: at() });
      if (headers.length || (auth && auth.type !== "none")) {
        onFrame({
          direction: "info",
          text: "The browser preview cannot send headers or auth in the handshake; the desktop app does.",
          atMs: at(),
        });
      }
      socket.onmessage = (event) =>
        onFrame(
          typeof event.data === "string"
            ? { direction: "received", text: event.data, atMs: at() }
            : { direction: "received", text: "binary message", binary: true, atMs: at() },
        );
      socket.onclose = (event) =>
        onFrame({ direction: "info", text: event.code === 1000 || event.code === 1005 ? "Closed" : `Closed: ${event.code} ${event.reason}`, atMs: at() });
      return {
        async send(text) {
          const missingNow = new Set<string>();
          const resolved = resolveText(text, vars, missingNow);
          if (missingNow.size) throw `unresolved variables: ${[...missingNow].sort().join(", ")}`;
          if (socket.readyState !== WebSocket.OPEN) throw "the connection is closed";
          socket.send(resolved);
          onFrame({ direction: "sent", text: resolved, atMs: at() });
        },
        async close() {
          socket.close(1000);
        },
      };
    },
    async graphqlSchema(root, entry, environmentId, refresh) {
      const key = entry.request.url.trim();
      const previous = graphqlCache.get(key) ?? null;
      if (!refresh) return previous ? { ...previous, cached: true, added: [], removed: [], compared: false } : null;
      const probe = clone(entry);
      probe.request.method = "POST";
      probe.request.body = null;
      probe.request.form = null;
      probe.request.bodyFile = null;
      probe.request.graphql = { query: INTROSPECTION_QUERY, variables: "", operationName: "IntrospectionQuery" };
      probe.scripts = { pre: "", test: "" };
      const report = await this.run(root, probe, environmentId);
      if (!report.response) throw report.error?.message ?? "no response";
      let body: { data?: { __schema?: unknown }; errors?: { message?: string }[] };
      try {
        body = JSON.parse(report.response.body);
      } catch {
        throw `${report.response.status} ${report.response.statusText}: the answer is not JSON, is this a GraphQL endpoint?`;
      }
      if (!body.data?.__schema) {
        const reason = body.errors?.[0]?.message ?? `${report.response.status} ${report.response.statusText}`;
        throw `no schema in the answer: ${reason} (is introspection turned off?)`;
      }
      const introspection = JSON.stringify({ __schema: body.data.__schema });
      const before = previous ? schemaNames(previous.introspection) : null;
      const after = schemaNames(introspection);
      const schema: GraphqlSchema = {
        introspection,
        added: before ? [...after].filter((n) => !before.has(n)).sort() : [],
        removed: before ? [...before].filter((n) => !after.has(n)).sort() : [],
        compared: !!before,
        fetchedAt: Math.floor(Date.now() / 1000),
        cached: false,
      };
      graphqlCache.set(key, schema);
      return schema;
    },
    browserVariables(environmentId) {
      const env = environments.find((e) => e.id === environmentId);
      const vars: Record<string, string> = {};
      for (const v of env?.variables ?? []) {
        const value = v.secret ? secrets.get(secretKey(environmentId, v.name)) : v.value;
        if (value !== undefined) vars[v.name] = value;
      }
      return vars;
    },
  };
}

export const backend: WorkspaceBackend = insideTauri ? tauriBackend : memoryBackend();
