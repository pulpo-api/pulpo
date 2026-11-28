<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { t } from "../i18n";
import { backend, type CapturedCall, type HarFlow } from "../workspace";

const props = defineProps<{
  root: string;
  /** http(s) values of the active environment, to pick the API from. */
  suggestions: string[];
}>();
const emit = defineEmits<{ close: []; saved: [made: HarFlow] }>();

const SETTINGS = "pulpo.capture";
const target = ref(props.suggestions[0] ?? "");
const port = ref(8899);
const cors = ref(true);
const lan = ref(false);
try {
  const saved = JSON.parse(localStorage.getItem(SETTINGS) ?? "{}");
  if (typeof saved.target === "string" && saved.target) target.value = saved.target;
  if (typeof saved.port === "number") port.value = saved.port;
  if (typeof saved.cors === "boolean") cors.value = saved.cors;
} catch {
  /* defaults */
}

const urls = ref<string[]>([]);
const calls = ref<CapturedCall[]>([]);
const chosen = ref<Set<number>>(new Set());
const filter = ref("");
const hideAssets = ref(true);
const openId = ref(0);
const name = ref("");
const problem = ref("");
const busy = ref(false);
const copied = ref(false);
let unlisten: (() => void) | null = null;

const ASSET = /\.(js|mjs|css|map|png|jpe?g|gif|svg|ico|webp|woff2?|ttf|eot)(\?|$)/i;

onMounted(async () => {
  unlisten =
    (await backend.onCaptureCall?.((call) => {
      calls.value = [...calls.value, call];
      if (!(hideAssets.value && ASSET.test(call.url))) chosen.value = new Set([...chosen.value, call.id]);
    })) ?? null;
});
onUnmounted(() => {
  unlisten?.();
  void backend.captureStop?.();
});

const running = computed(() => urls.value.length > 0);

async function start() {
  problem.value = "";
  busy.value = true;
  try {
    const state = await backend.captureStart!({ target: target.value.trim(), port: port.value, cors: cors.value, lan: lan.value });
    urls.value = state.urls;
    if (!name.value) name.value = t("Capture {0}", { 0: new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) });
    try {
      localStorage.setItem(SETTINGS, JSON.stringify({ target: target.value.trim(), port: port.value, cors: cors.value }));
    } catch {
      /* not remembered */
    }
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = false;
}

async function stop() {
  await backend.captureStop?.();
  urls.value = [];
}

const shown = computed(() => {
  const words = filter.value.toLowerCase().split(/\s+/).filter(Boolean);
  return calls.value.filter((c) => {
    if (hideAssets.value && ASSET.test(c.url)) return false;
    const text = `${c.method} ${c.url} ${c.status}`.toLowerCase();
    return words.every((w) => text.includes(w));
  });
});

function toggle(id: number) {
  const next = new Set(chosen.value);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  chosen.value = next;
}

const picked = computed(() => calls.value.filter((c) => chosen.value.has(c.id) && shown.value.includes(c)));

async function save() {
  if (!backend.captureSave || !picked.value.length) return;
  problem.value = "";
  busy.value = true;
  try {
    const made = await backend.captureSave(props.root, picked.value, name.value.trim() || t("Capture"));
    emit("saved", made);
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = false;
}

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    copied.value = true;
    setTimeout(() => (copied.value = false), 1500);
  } catch {
    /* select it by hand */
  }
}

const path = (url: string) => url.replace(/^https?:\/\/[^/]+/, "") || "/";

function pretty(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
</script>

<template>
  <div class="backdrop" @click.self="emit('close')" @keydown.esc="emit('close')">
    <section class="card capture" role="dialog" :aria-label="$t('Capture traffic')">
      <header>
        <div>
          <h2>{{ $t("Capture traffic") }}</h2>
          <p class="muted small">
            {{ $t("Pulpo stands between your app and its API: point the app to Pulpo's address, use it as always, and save what went through as requests and a flow. No certificates needed.") }}
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <p v-if="!backend.captureStart" class="note">{{ $t("Capturing runs in the desktop app, or with") }} <code>pulpo capture</code>.</p>

      <div class="row">
        <label class="grow">
          {{ $t("The real API") }}
          <input v-model="target" list="capture-targets" spellcheck="false" placeholder="https://api.example.com" :disabled="running" />
          <datalist id="capture-targets">
            <option v-for="s in suggestions" :key="s" :value="s" />
          </datalist>
        </label>
        <label>{{ $t("Port") }} <input v-model.number="port" type="number" min="0" max="65535" :disabled="running" /></label>
        <button v-if="!running" class="primary" :disabled="busy || !target.trim() || !backend.captureStart" @click="start">⏺ {{ $t("Start") }}</button>
        <button v-else @click="stop">■ {{ $t("Stop") }}</button>
      </div>
      <div class="row small">
        <label class="check" :title="$t('Answers preflights and adds CORS headers, so a front end on another local port can call a remote API.')">
          <input v-model="cors" type="checkbox" :disabled="running" /> {{ $t("Open CORS for local front ends") }}
        </label>
        <label class="check" :title="$t('Listens on the network too, so a phone on the same Wi-Fi can use it. Anyone on that network could then reach the API through your computer.')">
          <input v-model="lan" type="checkbox" :disabled="running" /> {{ $t("Also for devices on my network") }}
        </label>
      </div>

      <div v-if="running" class="point">
        <span>{{ $t("Point your app to") }}</span>
        <template v-for="u in urls" :key="u">
          <code>{{ u }}</code>
        </template>
        <span class="muted">{{ $t("instead of") }} <code>{{ target }}</code></span>
        <button class="ghost small" @click="copy(urls[0])">{{ copied ? $t("Copied") : $t("Copy") }}</button>
      </div>
      <p v-if="problem" class="warn">{{ problem }}</p>

      <div class="row small">
        <input v-model="filter" class="grow" spellcheck="false" :placeholder="$t('Filter: method, path, status')" />
        <label class="check"><input v-model="hideAssets" type="checkbox" /> {{ $t("Hide scripts, styles and images") }}</label>
        <span class="muted">{{ $t("{0} calls", { 0: shown.length }) }}</span>
      </div>

      <div class="list">
        <p v-if="!shown.length" class="muted small">
          {{ running ? $t("Waiting for calls: use your app.") : $t("Start, then use your app: every call shows up here.") }}
        </p>
        <div v-for="c in shown" :key="c.id" class="call" :class="{ open: openId === c.id }">
          <div class="line">
            <input type="checkbox" :checked="chosen.has(c.id)" @change="toggle(c.id)" />
            <button class="pick" @click="openId = openId === c.id ? 0 : c.id">
              <span class="status" :class="c.error || c.status >= 500 ? 'bad' : c.status >= 400 ? 'warn' : 'ok'">{{ c.error ? "✗" : c.status }}</span>
              <code>{{ c.method }}</code>
              <span class="path">{{ path(c.url) }}</span>
              <span class="muted">{{ c.durationMs }} ms</span>
            </button>
          </div>
          <div v-if="openId === c.id" class="detail">
            <p v-if="c.error" class="warn">{{ c.error }}</p>
            <p class="muted small"><code>{{ c.url }}</code></p>
            <p v-for="([k, v], i) in c.headers" :key="i" class="muted small"><b>{{ k }}</b>: {{ v }}</p>
            <template v-if="c.body">
              <h4>{{ $t("Sent") }}</h4>
              <pre>{{ pretty(c.body) }}</pre>
            </template>
            <template v-if="c.responseBody">
              <h4>{{ $t("Received") }}</h4>
              <pre>{{ pretty(c.responseBody) }}</pre>
            </template>
          </div>
        </div>
      </div>

      <footer class="row">
        <label class="grow">{{ $t("Save as") }} <input v-model="name" spellcheck="false" /></label>
        <button class="primary" :disabled="busy || !picked.length || !backend.captureSave" @click="save">
          {{ $t("Save {0} as requests and a flow", { 0: picked.length }) }}
        </button>
      </footer>
      <p class="muted small">
        {{ $t("Tokens and ids a response gave and a later call sent back become variables, as with a HAR. Captured headers can hold live tokens: check the requests before you commit them.") }}
      </p>
    </section>
  </div>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.45);
  display: flex;
  align-items: flex-start;
  justify-content: center;
  padding: 40px 16px;
  z-index: 50;
  overflow: auto;
}
.capture {
  width: min(920px, 100%);
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 18px 20px;
  max-height: calc(100vh - 80px);
}
header {
  display: flex;
  justify-content: space-between;
  gap: 12px;
}
h2 {
  margin: 0 0 4px;
  font-size: 18px;
}
h4 {
  margin: 6px 0 2px;
  font-size: 12px;
}
.small {
  font-size: 12px;
}
p.small {
  margin: 0;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  align-items: flex-end;
}
.row label {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 12px;
}
.row label.check {
  flex-direction: row;
  align-items: center;
}
.grow {
  flex: 1;
  min-width: 200px;
}
.point {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
  padding: 8px 10px;
  border: 1px solid var(--accent);
  border-radius: 6px;
  background: var(--accent-soft);
  font-size: 13px;
}
.list {
  overflow: auto;
  min-height: 120px;
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 4px;
}
.call {
  border-bottom: 1px solid var(--border);
}
.line {
  display: flex;
  align-items: center;
  gap: 6px;
}
.pick {
  flex: 1;
  display: grid;
  grid-template-columns: 40px 64px 1fr auto;
  gap: 8px;
  align-items: center;
  text-align: left;
  background: none;
  border: none;
  padding: 4px;
  cursor: pointer;
  font-size: 13px;
}
.path {
  font-family: var(--mono);
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.status {
  font-weight: 600;
  font-size: 12px;
}
.status.ok {
  color: var(--ok);
}
.status.warn {
  color: var(--m-patch);
}
.status.bad {
  color: var(--m-delete);
}
.detail {
  padding: 4px 8px 10px 30px;
}
pre {
  margin: 0;
  padding: 6px 8px;
  max-height: 220px;
  overflow: auto;
  font-family: var(--mono);
  font-size: 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 6px;
  white-space: pre-wrap;
  user-select: text;
}
.warn {
  color: var(--m-delete);
  font-size: 12px;
  margin: 0;
}
.note {
  font-size: 12px;
  margin: 0;
}
</style>
