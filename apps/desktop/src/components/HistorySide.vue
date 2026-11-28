<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { locale } from "../i18n";
import { backend, type HistoryEntry } from "../workspace";

/** The side panel's History view: the last sends, newest first; a click opens the request. */
const props = defineProps<{
  root: string;
  /** Changes after every send, to load the list again. */
  tick: number;
  known: Record<string, string>;
}>();
const emit = defineEmits<{ open: [id: string]; all: [] }>();

const query = ref("");
const entries = ref<HistoryEntry[]>([]);

async function load() {
  try {
    entries.value = backend.historyList ? await backend.historyList(props.root, query.value, 150) : [];
  } catch {
    entries.value = [];
  }
}
watch(() => [props.root, props.tick, query.value], load, { immediate: true });

const days = computed(() => {
  const out: [string, HistoryEntry[]][] = [];
  for (const e of entries.value) {
    const day = new Date(e.at).toLocaleDateString(locale.value, { weekday: "short", day: "numeric", month: "short" });
    const last = out[out.length - 1];
    if (last && last[0] === day) last[1].push(e);
    else out.push([day, [e]]);
  }
  return out;
});
const time = (at: string) => new Date(at).toLocaleTimeString(locale.value, { hour: "2-digit", minute: "2-digit" });
const tone = (e: HistoryEntry) => (e.status === undefined || e.status >= 500 ? "bad" : e.status >= 400 ? "warn" : "ok");
</script>

<template>
  <section class="side">
    <header>
      <strong>{{ $t("History") }}</strong>
      <button class="link" @click="emit('all')">{{ $t("Open all") }}</button>
    </header>
    <input v-model="query" class="search" type="search" spellcheck="false" :placeholder="$t('Search: name, URL, status (404), environment…')" />
    <p v-if="!entries.length" class="muted small">{{ $t("Nothing sent yet: every Send lands here.") }}</p>
    <template v-for="[day, list] in days" :key="day">
      <h4>{{ day }}</h4>
      <button
        v-for="e in list"
        :key="e.at + e.requestId"
        class="entry"
        :disabled="!known[e.requestId]"
        :title="known[e.requestId] ? e.url : $t('this request is not in the collection any more')"
        @click="emit('open', e.requestId)"
      >
        <span class="method" :class="`m-${e.method.toLowerCase()}`">{{ e.method }}</span>
        <span class="name">{{ e.name }}</span>
        <span class="status" :class="tone(e)">{{ e.status ?? "✗" }}</span>
        <span class="muted time">{{ time(e.at) }}</span>
      </button>
    </template>
  </section>
</template>

<style scoped>
.side {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  overflow-y: auto;
}
header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 6px;
}
.search {
  margin-bottom: 6px;
}
h4 {
  margin: 8px 0 2px;
  font-size: 11px;
  text-transform: uppercase;
  color: var(--muted);
}
.entry {
  display: grid;
  grid-template-columns: 52px minmax(0, 1fr) auto auto;
  gap: 6px;
  align-items: center;
  padding: 5px 6px;
  border: none;
  border-radius: 6px;
  background: none;
  color: var(--text);
  text-align: left;
  cursor: pointer;
  font-size: 13px;
}
.entry:hover:not(:disabled) {
  background: var(--bg);
}
.entry:disabled {
  opacity: 0.55;
  cursor: default;
}
.method {
  font-size: 10px;
  font-weight: 700;
}
.name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.status {
  font-size: 12px;
  font-weight: 600;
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
.time {
  font-size: 11px;
}
.small {
  font-size: 12px;
}
.m-get {
  color: var(--m-get);
}
.m-post {
  color: var(--m-post);
}
.m-put {
  color: var(--m-put);
}
.m-patch {
  color: var(--m-patch);
}
.m-delete {
  color: var(--m-delete);
}
</style>
