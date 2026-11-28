<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { locale, t } from "../i18n";
import { backend, type HistoryEntry } from "../workspace";

const props = defineProps<{
  root: string;
  /** Request id → name, to tell which requests still exist. */
  known: Record<string, string>;
}>();
const settings = defineModel<{ on: boolean; bodies: boolean }>("settings", { required: true });
const emit = defineEmits<{ close: []; open: [requestId: string] }>();

const query = ref("");
const entries = ref<HistoryEntry[]>([]);
const openAt = ref("");
const armed = ref(false);
const problem = ref("");

async function load() {
  if (!backend.historyList) return;
  try {
    entries.value = await backend.historyList(props.root, query.value, 300);
    problem.value = "";
  } catch (e) {
    problem.value = String(e);
  }
}
onMounted(load);
let timer: ReturnType<typeof setTimeout> | null = null;
watch(query, () => {
  if (timer) clearTimeout(timer);
  timer = setTimeout(load, 200);
});

async function clear() {
  if (!armed.value) {
    armed.value = true;
    setTimeout(() => (armed.value = false), 3000);
    return;
  }
  armed.value = false;
  await backend.historyClear?.(props.root);
  await load();
}

/** Entries by day, newest first: [label, entries]. */
const days = computed(() => {
  const out: [string, HistoryEntry[]][] = [];
  for (const e of entries.value) {
    const day = new Date(e.at).toLocaleDateString(locale.value, { weekday: "short", day: "numeric", month: "short", year: "numeric" });
    const last = out[out.length - 1];
    if (last && last[0] === day) last[1].push(e);
    else out.push([day, [e]]);
  }
  return out;
});

const time = (at: string) => new Date(at).toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const statusClass = (e: HistoryEntry) =>
  e.status === undefined ? "bad" : e.status >= 500 ? "bad" : e.status >= 400 ? "warn" : e.status >= 300 ? "mid" : "ok";

function pretty(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

const intro = computed(() =>
  t(
    "Everything you sent from this workspace, newest first. It stays on this computer (.pulpo/history.jsonl, never in git) and keeps URLs with their {0}, not the resolved values.",
    { 0: "{{variables}}" },
  ),
);

const empty = computed(() =>
  query.value ? t("Nothing sent matches “{0}”.", { 0: query.value }) : t("Nothing sent yet: every Send lands here."),
);
</script>

<template>
  <div class="backdrop" @click.self="emit('close')" @keydown.esc="emit('close')">
    <section class="card history" role="dialog" :aria-label="$t('History')">
      <header>
        <div>
          <h2>{{ $t("History") }}</h2>
          <p class="muted small">
            {{ intro }}
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <div class="row">
        <input v-model="query" class="search" spellcheck="false" :placeholder="$t('Search: name, URL, status (404), environment…')" />
        <label class="check"><input v-model="settings.on" type="checkbox" /> {{ $t("Keep history") }}</label>
        <label class="check" :title="$t('Responses can hold personal data or tokens: keep bodies only if you need them.')">
          <input v-model="settings.bodies" type="checkbox" :disabled="!settings.on" /> {{ $t("Also keep bodies") }}
        </label>
        <button class="ghost danger" :class="{ armed }" :disabled="!entries.length && !query" @click="clear">
          {{ armed ? $t("Click again to clear") : $t("Clear") }}
        </button>
      </div>
      <p v-if="problem" class="warn">{{ problem }}</p>

      <div class="list">
        <p v-if="!entries.length" class="muted small">{{ empty }}</p>
        <template v-for="[day, list] in days" :key="day">
          <h3>{{ day }}</h3>
          <div v-for="e in list" :key="e.at + e.requestId" class="entry" :class="{ open: openAt === e.at }">
            <button class="line" @click="openAt = openAt === e.at ? '' : e.at">
              <span class="muted time">{{ time(e.at) }}</span>
              <span class="status" :class="statusClass(e)">{{ e.status ?? "✗" }}</span>
              <code class="method">{{ e.method }}</code>
              <span class="name">{{ e.name }}<template v-if="e.dataset"> · ◆ {{ e.dataset }}</template></span>
              <span class="url muted">{{ e.url }}</span>
              <span class="muted small">
                <template v-if="e.durationMs !== undefined">{{ e.durationMs }} ms</template>
                <template v-if="e.environment"> · {{ e.environment }}</template>
                <template v-if="e.testsPassed + e.testsFailed"> · {{ $t("tests {0}/{1}", { 0: e.testsPassed, 1: e.testsPassed + e.testsFailed }) }}</template>
              </span>
            </button>
            <div v-if="openAt === e.at" class="detail">
              <p v-if="e.error" class="warn">{{ e.error }}</p>
              <p class="muted small">
                <code>{{ e.requestId }}</code>
                <button v-if="known[e.requestId]" class="link" @click="emit('open', e.requestId)">{{ $t("Open request") }}</button>
                <span v-else> · {{ $t("this request is not in the collection any more") }}</span>
              </p>
              <template v-if="e.requestBody">
                <h4>{{ $t("Sent") }}</h4>
                <pre>{{ pretty(e.requestBody) }}</pre>
              </template>
              <template v-if="e.responseBody">
                <h4>{{ $t("Received") }}</h4>
                <pre>{{ pretty(e.responseBody) }}</pre>
              </template>
              <p v-if="!e.requestBody && !e.responseBody" class="muted small">{{ $t("Bodies were not kept for this send.") }}</p>
            </div>
          </div>
        </template>
      </div>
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
.history {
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
h3 {
  margin: 10px 0 4px;
  font-size: 12px;
  color: var(--muted);
  text-transform: uppercase;
}
h4 {
  margin: 6px 0 2px;
  font-size: 12px;
}
.small {
  font-size: 12px;
  margin: 0;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  align-items: center;
}
.search {
  flex: 1;
  min-width: 200px;
}
.check {
  display: flex;
  gap: 4px;
  align-items: center;
  font-size: 12px;
}
.list {
  overflow: auto;
  min-height: 120px;
}
.entry {
  border-bottom: 1px solid var(--border);
}
.line {
  display: grid;
  grid-template-columns: 88px 44px 64px minmax(120px, 1fr) minmax(120px, 1.4fr) auto;
  gap: 8px;
  align-items: center;
  width: 100%;
  text-align: left;
  background: none;
  border: none;
  padding: 5px 4px;
  cursor: pointer;
  font-size: 13px;
}
.line:hover,
.entry.open .line {
  background: var(--accent-soft);
}
.time {
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.status {
  font-weight: 600;
  font-size: 12px;
}
.status.ok {
  color: var(--ok);
}
.status.mid {
  color: var(--m-put);
}
.status.warn {
  color: var(--m-patch);
}
.status.bad {
  color: var(--m-delete);
}
.method {
  font-size: 11px;
}
.name,
.url {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.url {
  font-family: var(--mono);
  font-size: 11px;
}
.detail {
  padding: 4px 8px 10px;
}
pre {
  margin: 0;
  padding: 6px 8px;
  max-height: 240px;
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
.armed {
  color: var(--m-delete);
}
@media (max-width: 700px) {
  .line {
    grid-template-columns: 84px 40px 56px 1fr;
  }
  .line .url,
  .line > .small {
    display: none;
  }
}
</style>
