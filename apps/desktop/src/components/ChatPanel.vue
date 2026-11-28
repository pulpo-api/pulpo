<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref, watch } from "vue";
import { t } from "../i18n";
import { blocks } from "../markdown";
import MdSpans from "./MdSpans.vue";
import { backend, type AiProvider, type ChatMessage, type ChatToolCall } from "../workspace";

const props = defineProps<{
  root: string;
  /** What the window shows now, for the app_* tools. */
  appState: () => unknown;
  /** A few lines about what is on screen, added to the AI's instructions. */
  context: () => string;
  /** Text to start the message with (e.g. "Create a flow that…"). */
  prefill?: string;
}>();
const emit = defineEmits<{ close: []; openRequest: [id: string]; openFlow: [id: string]; changed: [] }>();

interface Preset {
  id: string;
  name: string;
  kind: AiProvider["kind"];
  baseUrl: string;
  model: string;
  /** "yes": needs a key; "no": local, no key; "maybe": depends on the server. */
  key: "yes" | "no" | "maybe";
}

/** Any AI the person already has: their own key, or a model on their machine. */
const PRESETS: Preset[] = [
  { id: "ollama", name: "Ollama", kind: "ollama", baseUrl: "http://localhost:11434", model: "", key: "no" },
  { id: "lmstudio", name: "LM Studio", kind: "openai", baseUrl: "http://localhost:1234/v1", model: "", key: "no" },
  { id: "anthropic", name: "Anthropic (Claude)", kind: "anthropic", baseUrl: "https://api.anthropic.com", model: "claude-opus-5-5", key: "yes" },
  { id: "openai", name: "OpenAI", kind: "openai", baseUrl: "https://api.openai.com/v1", model: "", key: "yes" },
  { id: "gemini", name: "Google Gemini", kind: "openai", baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai", model: "", key: "yes" },
  { id: "mistral", name: "Mistral", kind: "openai", baseUrl: "https://api.mistral.ai/v1", model: "", key: "yes" },
  { id: "deepseek", name: "DeepSeek", kind: "openai", baseUrl: "https://api.deepseek.com/v1", model: "", key: "yes" },
  { id: "groq", name: "Groq", kind: "openai", baseUrl: "https://api.groq.com/openai/v1", model: "", key: "yes" },
  { id: "openrouter", name: "OpenRouter", kind: "openai", baseUrl: "https://openrouter.ai/api/v1", model: "", key: "yes" },
  { id: "custom", name: "", kind: "openai", baseUrl: "", model: "", key: "maybe" },
];

const SETTINGS = "pulpo.chat";
const MAX_TURNS = 15;

/** Tools that change files or call an API: the person says yes first. */
function needsApproval(call: ChatToolCall): boolean {
  const a = call.arguments ?? {};
  switch (call.name) {
    case "run_request":
    case "run_folder":
    case "run_flow":
    case "create_request":
    case "update_request":
    case "import_collection":
    case "save_flow":
    case "flow_from_har":
      return true;
    case "chain_folder":
      return !!a.run || !!a.flowName;
    case "sync_contract":
      return !!a.apply || !!a.from;
    default:
      return false;
  }
}

const settings = reactive({ preset: "ollama", kind: "openai" as AiProvider["kind"], baseUrl: "http://localhost:11434/v1", model: "" });
try {
  Object.assign(settings, JSON.parse(localStorage.getItem(SETTINGS) ?? "{}"));
} catch {
  /* defaults */
}
watch(settings, () => {
  try {
    localStorage.setItem(SETTINGS, JSON.stringify(settings));
  } catch {
    /* kept for this session */
  }
});

// Ollama used to go through its OpenAI-compatible address, whose small context cut answers.
if (settings.preset === "ollama" && settings.kind === "openai") {
  settings.kind = "ollama";
  settings.baseUrl = settings.baseUrl.replace(/\/v1\/?$/, "");
}

const preset = computed(() => PRESETS.find((p) => p.id === settings.preset) ?? PRESETS[PRESETS.length - 1]);
const provider = computed<AiProvider>(() => ({ kind: settings.kind, baseUrl: settings.baseUrl.trim(), model: settings.model.trim() }));
const showSettings = ref(false);
const hasKey = ref(false);
const keyInput = ref("");
const available = computed(() => !!backend.chatComplete);
const ready = computed(() => !!provider.value.baseUrl && !!provider.value.model && (preset.value.key !== "yes" || hasKey.value));

function pickPreset(id: string) {
  const p = PRESETS.find((x) => x.id === id);
  if (!p) return;
  settings.preset = p.id;
  settings.kind = p.kind;
  if (p.id !== "custom") settings.baseUrl = p.baseUrl;
  settings.model = p.model;
}

async function refreshKey() {
  try {
    hasKey.value = backend.chatKeyStatus ? await backend.chatKeyStatus(provider.value) : false;
  } catch {
    hasKey.value = false;
  }
}
watch(() => [settings.kind, settings.baseUrl], refreshKey);

async function saveKey(value: string) {
  if (!backend.chatSetKey) return;
  try {
    await backend.chatSetKey(provider.value, value);
    keyInput.value = "";
    await refreshKey();
  } catch (e) {
    problem.value = String(e);
  }
}

watch(
  () => props.prefill,
  (text) => {
    if (text) {
      draft.value = text;
      void nextTick(() => input.value?.focus());
    }
  },
);

onMounted(async () => {
  if (props.prefill) draft.value = props.prefill;
  await refreshKey();
  if (!ready.value) showSettings.value = true;
  input.value?.focus();
});

// ---- the conversation: in memory only (responses can hold sensitive data)
interface Entry {
  message: ChatMessage;
  /** For assistant tool calls: their state and result, by call id. */
  calls?: Record<string, { state: "asking" | "running" | "done" | "declined"; result?: string; isError?: boolean; open?: boolean }>;
}
const entries = ref<Entry[]>([]);
const draft = ref("");
const busy = ref(false);
const problem = ref("");
const input = ref<HTMLTextAreaElement | null>(null);
const log = ref<HTMLElement | null>(null);
/** Calls waiting for the person: call id → answer. */
const waiting = new Map<string, (yes: boolean) => void>();
let stopped = false;

function scrollDown() {
  void nextTick(() => log.value?.scrollTo({ top: log.value.scrollHeight }));
}

const wire = () => entries.value.map((e) => e.message);

async function send() {
  const text = draft.value.trim();
  if (!text || busy.value || !ready.value) return;
  draft.value = "";
  problem.value = "";
  entries.value.push({ message: { role: "user", content: text } });
  scrollDown();
  busy.value = true;
  stopped = false;
  try {
    for (let turn = 0; turn < MAX_TURNS && !stopped; turn++) {
      const reply = await backend.chatComplete!(provider.value, props.context(), wire());
      const entry: Entry = { message: reply, calls: {} };
      entries.value.push(entry);
      scrollDown();
      const calls = reply.toolCalls ?? [];
      if (!calls.length) break;
      for (const call of calls) {
        const state = reactive({ state: "running" as "asking" | "running" | "done" | "declined", result: "", isError: false, open: false });
        entry.calls![call.id] = state;
        const live = entries.value[entries.value.length - 1].calls![call.id];
        let yes = true;
        if (needsApproval(call)) {
          live.state = "asking";
          scrollDown();
          yes = await new Promise<boolean>((resolve) => waiting.set(call.id, resolve));
          waiting.delete(call.id);
        }
        let result: { text: string; isError: boolean };
        if (!yes || stopped) {
          live.state = "declined";
          result = { text: "The person declined this action. Do not try it again unless they ask.", isError: true };
        } else {
          live.state = "running";
          result = await runTool(call);
          live.state = "done";
          // Files changed: the tree and the flows load again.
          if (needsApproval(call) && !call.name.startsWith("run_") && !result.isError) emit("changed");
        }
        live.result = result.text;
        live.isError = result.isError;
        entries.value.push({ message: { role: "tool", content: result.text, toolCallId: call.id, isError: result.isError } });
      }
    }
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = false;
  scrollDown();
}

async function runTool(call: ChatToolCall): Promise<{ text: string; isError: boolean }> {
  const a = call.arguments ?? {};
  if (call.name === "app_open") {
    // The chat lives in the window: open it here, no bridge needed.
    if (typeof a.request === "string") emit("openRequest", a.request);
    else if (typeof a.flow === "string") emit("openFlow", a.flow);
    else return { text: "pass request or flow", isError: true };
    return { text: "Shown in the Pulpo app.", isError: false };
  }
  try {
    return await backend.chatTool!(props.root, call.name, a, props.appState());
  } catch (e) {
    return { text: String(e), isError: true };
  }
}

function answer(id: string, yes: boolean) {
  waiting.get(id)?.(yes);
}

function stop() {
  stopped = true;
  for (const resolve of waiting.values()) resolve(false);
}

function clear() {
  stop();
  entries.value = [];
  problem.value = "";
}

function onKey(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    void send();
  }
}

function short(args: Record<string, unknown>): string {
  const text = JSON.stringify(args ?? {});
  return text.length > 120 ? `${text.slice(0, 120)}…` : text;
}

const keyHint = computed(() =>
  preset.value.key === "no"
    ? t("No key needed: the model runs on your computer.")
    : hasKey.value
      ? t("Key saved in your system keychain.")
      : t("Paste your key: it goes to your system keychain, never to a file or to Pulpo."),
);
</script>

<template>
  <aside class="chat" :aria-label="$t('Chat with your AI')">
    <header>
      <strong>{{ $t("Chat with your AI") }}</strong>
      <span class="muted small who">{{ provider.model || $t("no model yet") }}</span>
      <button class="ghost small" :title="$t('Choose your AI')" @click="showSettings = !showSettings">⚙</button>
      <button class="ghost small" :title="$t('New conversation')" :disabled="!entries.length" @click="clear">⟲</button>
      <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
    </header>

    <p v-if="!available" class="note">{{ $t("The chat runs in the desktop app.") }}</p>

    <section v-if="showSettings && available" class="settings">
      <p class="muted small">
        {{ $t("Pulpo uses the AI you choose: a model on your computer (free) or your own key from any provider. Pulpo itself sends nothing anywhere else.") }}
      </p>
      <label>
        {{ $t("AI") }}
        <select :value="settings.preset" @change="pickPreset(($event.target as HTMLSelectElement).value)">
          <option v-for="p in PRESETS" :key="p.id" :value="p.id">
            {{ p.id === "custom" ? $t("Other (OpenAI-compatible)") : p.key === "no" ? `${p.name} · ${$t("local, free")}` : p.name }}
          </option>
        </select>
      </label>
      <label v-if="settings.preset === 'custom'">
        {{ $t("Format") }}
        <select v-model="settings.kind">
          <option value="openai">{{ $t("OpenAI-compatible") }}</option>
          <option value="anthropic">Anthropic Messages</option>
          <option value="ollama">Ollama</option>
        </select>
      </label>
      <label>
        {{ $t("Address") }}
        <input v-model="settings.baseUrl" spellcheck="false" placeholder="http://localhost:11434/v1" />
      </label>
      <label>
        {{ $t("Model") }}
        <input v-model="settings.model" spellcheck="false" :placeholder="$t('The model name, as your provider lists it')" />
      </label>
      <template v-if="preset.key !== 'no'">
        <label>
          {{ $t("API key") }}
          <span class="key-row">
            <input v-model="keyInput" type="password" autocomplete="off" spellcheck="false" :placeholder="hasKey ? '••••••••' : ''" />
            <button :disabled="!keyInput.trim()" @click="saveKey(keyInput)">{{ $t("Save") }}</button>
            <button v-if="hasKey" class="ghost" @click="saveKey('')">{{ $t("Remove") }}</button>
          </span>
        </label>
      </template>
      <p class="muted small">{{ keyHint }}</p>
      <button class="primary" :disabled="!ready" @click="showSettings = false">{{ $t("Done") }}</button>
    </section>

    <div ref="log" class="log">
      <div v-if="!entries.length && !showSettings" class="empty muted small">
        <p>{{ $t("Ask about what you have on screen, for example:") }}</p>
        <ul>
          <li>{{ $t("Why does this request fail?") }}</li>
          <li>{{ $t("Write tests for this response.") }}</li>
          <li>{{ $t("Check the flow I just ran.") }}</li>
          <li>{{ $t("Create a flow that logs in and lists my appointments.") }}</li>
        </ul>
        <p>{{ $t("It reads the collection by itself; it asks you before changing files or calling an API.") }}</p>
      </div>
      <template v-for="(entry, i) in entries" :key="i">
        <div v-if="entry.message.role === 'user'" class="msg user">{{ entry.message.content }}</div>
        <template v-else-if="entry.message.role === 'assistant'">
          <div v-if="entry.message.content" class="msg ai">
            <template v-for="(b, j) in blocks(entry.message.content)" :key="j">
              <pre v-if="b.kind === 'code'">{{ b.text }}</pre>
              <h4 v-else-if="b.kind === 'heading'"><MdSpans :spans="b.spans" /></h4>
              <blockquote v-else-if="b.kind === 'quote'"><MdSpans :spans="b.spans" /></blockquote>
              <component :is="b.ordered ? 'ol' : 'ul'" v-else-if="b.kind === 'list'">
                <li v-for="(item, k) in b.items" :key="k"><MdSpans :spans="item" /></li>
              </component>
              <p v-else><MdSpans :spans="b.spans" /></p>
            </template>
          </div>
          <div v-for="call in entry.message.toolCalls ?? []" :key="call.id" class="call" :class="entry.calls?.[call.id]?.state">
            <button class="call-head" @click="entry.calls![call.id] && (entry.calls![call.id].open = !entry.calls![call.id].open)">
              <span class="tool">{{ call.name }}</span>
              <span class="args">{{ short(call.arguments) }}</span>
              <span class="state">
                <template v-if="entry.calls?.[call.id]?.state === 'running'">…</template>
                <template v-else-if="entry.calls?.[call.id]?.state === 'declined'">{{ $t("declined") }}</template>
                <template v-else-if="entry.calls?.[call.id]?.isError">⚠</template>
                <template v-else-if="entry.calls?.[call.id]?.state === 'done'">✓</template>
              </span>
            </button>
            <div v-if="entry.calls?.[call.id]?.state === 'asking'" class="ask">
              <p>{{ $t("Your AI wants to do this. Allow it?") }}</p>
              <pre>{{ JSON.stringify(call.arguments, null, 2) }}</pre>
              <span class="ask-row">
                <button class="primary" @click="answer(call.id, true)">{{ $t("Allow") }}</button>
                <button @click="answer(call.id, false)">{{ $t("Decline") }}</button>
              </span>
            </div>
            <pre v-if="entry.calls?.[call.id]?.open && entry.calls?.[call.id]?.result" class="result">{{ entry.calls![call.id].result }}</pre>
          </div>
        </template>
      </template>
      <p v-if="busy" class="muted small thinking">{{ $t("Your AI is working…") }}</p>
      <p v-if="problem" class="problem">{{ problem }}</p>
    </div>

    <footer>
      <textarea
        ref="input"
        v-model="draft"
        rows="3"
        :disabled="!available || !ready"
        :placeholder="ready ? $t('Ask your AI (Enter to send, Shift+Enter for a new line)') : $t('Choose your AI first (⚙)')"
        @keydown="onKey"
      />
      <button v-if="busy" @click="stop">{{ $t("Stop") }}</button>
      <button v-else class="primary" :disabled="!draft.trim() || !ready" @click="send">{{ $t("Send") }}</button>
    </footer>
  </aside>
</template>

<style scoped>
.chat {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  width: min(440px, 100vw);
  display: flex;
  flex-direction: column;
  background: var(--surface);
  border-left: 1px solid var(--border);
  box-shadow: var(--shadow);
  z-index: 40;
}
header {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 10px 12px;
  border-bottom: 1px solid var(--border);
}
.who {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.small {
  font-size: 12px;
}
.note,
.problem {
  margin: 8px 12px;
  font-size: 12px;
}
.problem {
  color: var(--m-delete);
  white-space: pre-wrap;
}
.settings {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border-bottom: 1px solid var(--border);
}
.settings label {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 12px;
}
.settings p {
  margin: 0;
}
.key-row {
  display: flex;
  gap: 6px;
}
.key-row input {
  flex: 1;
}
.log {
  flex: 1;
  overflow: auto;
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.empty ul {
  padding-left: 18px;
}
.msg {
  padding: 8px 10px;
  border-radius: 8px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.msg p {
  margin: 0 0 6px;
}
.msg p:last-child {
  margin: 0;
}
.msg.ai {
  white-space: normal;
}
.msg.ai p {
  white-space: pre-wrap;
}
.msg h4 {
  margin: 4px 0 6px;
  font-size: 13px;
}
.msg ul,
.msg ol {
  margin: 0 0 6px;
  padding-left: 20px;
}
.msg li {
  margin: 2px 0;
}
.msg blockquote {
  margin: 0 0 6px;
  padding-left: 8px;
  border-left: 3px solid var(--border);
  color: var(--muted);
}
.msg.user {
  align-self: flex-end;
  background: var(--accent-soft);
  max-width: 90%;
}
.msg.ai {
  background: var(--bg);
}
pre {
  margin: 6px 0;
  padding: 6px 8px;
  font-family: var(--mono);
  font-size: 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 6px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.call {
  border: 1px solid var(--border);
  border-radius: 6px;
  font-size: 12px;
}
.call.asking {
  border-color: var(--accent);
}
.call-head {
  display: flex;
  gap: 6px;
  width: 100%;
  text-align: left;
  background: none;
  border: none;
  padding: 4px 8px;
  cursor: pointer;
}
.tool {
  font-family: var(--mono);
  font-weight: 600;
}
.args {
  flex: 1;
  color: var(--muted);
  font-family: var(--mono);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ask {
  padding: 4px 8px 8px;
}
.ask p {
  margin: 0;
}
.ask-row {
  display: flex;
  gap: 6px;
}
.result {
  margin: 0 8px 8px;
  max-height: 260px;
  overflow: auto;
}
.thinking {
  margin: 0;
}
footer {
  display: flex;
  gap: 6px;
  align-items: flex-end;
  padding: 10px 12px;
  border-top: 1px solid var(--border);
}
footer textarea {
  flex: 1;
  resize: vertical;
  font: inherit;
}
</style>
