<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { t } from "../i18n";
import { backend, type PluginInfo } from "../workspace";

const props = defineProps<{ root: string }>();
const emit = defineEmits<{ close: [] }>();

const plugins = ref<PluginInfo[]>([]);
const name = ref("");
const problem = ref("");
const note = ref("");
const busy = ref(false);

async function load() {
  if (!backend.pluginsList) return;
  try {
    plugins.value = await backend.pluginsList(props.root);
    problem.value = "";
  } catch (e) {
    problem.value = String(e);
  }
}
onMounted(load);

async function create() {
  if (!backend.pluginCreate || !name.value.trim()) return;
  busy.value = true;
  try {
    const id = await backend.pluginCreate(props.root, name.value.trim());
    note.value = t("Created plugins/{0}/: edit its main.js and come back here to see what it gives.", { 0: id });
    name.value = "";
    await load();
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = false;
}

/** `{{$name}}`, built here: a mustache inside the template would close early. */
const asTemplate = (fn: string) => `{{$${fn}}}`;

const intro = computed(() =>
  t(
    "Plugins live in the plugins/ folder of the workspace (shared through git) and are written in JavaScript: template functions you use as {0}, and auths a request picks in its Auth tab. They run in the same sandbox as scripts: no disk, no network unless the plugin asks for it, and a time limit.",
    { 0: "{{$name}}" },
  ),
);
</script>

<template>
  <div class="backdrop" @click.self="emit('close')" @keydown.esc="emit('close')">
    <section class="card plugins" role="dialog" :aria-label="$t('Plugins')">
      <header>
        <div>
          <h2>{{ $t("Plugins") }}</h2>
          <p class="muted small">{{ intro }}</p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <p v-if="!backend.pluginsList" class="note">{{ $t("Plugins run in the desktop app and with the command line.") }}</p>
      <p v-if="problem" class="warn">{{ problem }}</p>
      <p v-if="note" class="ok small">{{ note }}</p>

      <div class="list">
        <p v-if="!plugins.length" class="muted small">{{ $t("No plugins yet. Create one below to start from an example.") }}</p>
        <article v-for="p in plugins" :key="p.id" class="plugin" :class="{ broken: p.error }">
          <div class="head">
            <strong>{{ p.name }}</strong>
            <span class="muted small"><code>plugins/{{ p.id }}</code><template v-if="p.version"> · v{{ p.version }}</template></span>
            <span v-for="perm in p.permissions" :key="perm" class="chip warn-chip">{{ perm === "network" ? $t("uses the network") : perm }}</span>
          </div>
          <p v-if="p.description" class="small">{{ p.description }}</p>
          <p v-if="p.error" class="warn">{{ p.error }}</p>
          <p v-if="p.functions.length" class="small">
            {{ $t("Template functions:") }} <code v-for="f in p.functions" :key="f" class="fn">{{ asTemplate(f) }}</code>
          </p>
          <p v-if="p.auths.length" class="small">
            {{ $t("Auths:") }} <code v-for="a in p.auths" :key="a" class="fn">{{ a }}</code>
          </p>
        </article>
      </div>

      <footer class="row">
        <input v-model="name" spellcheck="false" :placeholder="$t('New plugin name, e.g. Signature')" @keydown.enter="create" />
        <button class="primary" :disabled="busy || !name.trim() || !backend.pluginCreate" @click="create">{{ $t("Create from an example") }}</button>
        <button class="ghost" @click="load">{{ $t("Reload") }}</button>
      </footer>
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
.plugins {
  width: min(760px, 100%);
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 18px 20px;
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
.small {
  font-size: 12px;
  margin: 0;
}
.list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.plugin {
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 8px 10px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.plugin.broken {
  border-color: var(--m-delete);
}
.head {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
}
.fn {
  margin-right: 6px;
}
.chip {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 4px;
}
.warn-chip {
  color: var(--m-patch);
  border: 1px solid var(--m-patch);
}
.warn {
  color: var(--m-delete);
  font-size: 12px;
  margin: 0;
}
.ok {
  color: var(--ok);
}
.note {
  font-size: 12px;
  margin: 0;
}
.row {
  display: flex;
  gap: 8px;
}
.row input {
  flex: 1;
}
</style>
