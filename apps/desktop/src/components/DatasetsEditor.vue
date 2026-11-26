<script setup lang="ts">
import { t } from "../i18n";
import { computed, ref } from "vue";
import type { Dataset } from "../workspace";
import CodeEditor from "./CodeEditor.vue";

/** Named sets of values a flow can send the request with (B11.4). */
const datasets = defineModel<Dataset[] | undefined>({ required: true });
const props = defineProps<{ body: string | null }>();
const emit = defineEmits<{ save: [] }>();

const open = ref(0);
const hint = computed(() =>
  t(
    "Named sets of values a flow can send this request with, such as the login of each test user. Their fields replace the same fields of the JSON body; what a set leaves out stays as the request has it. They are also {0} of that step, and their values can use the environment's variables, secrets included.",
    { 0: "{{variables}}" },
  ),
);

/** A new set starts from the request's JSON body, so only the values need changing. */
function add() {
  const list = datasets.value ?? [];
  let data = "{\n  \n}";
  const body = props.body ?? "";
  try {
    // `{"userId": {{userId}}}` counts: it is JSON once its variables are in.
    const parsed = JSON.parse(body.replace(/\{\{[^{}]*\}\}/g, "0"));
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) data = body.trim();
  } catch {
    /* not JSON: start empty */
  }
  let n = list.length + 1;
  while (list.some((d) => d.name === t("set {0}", { 0: n }))) n++;
  // The model updates once the parent has it: count on the new list.
  const next = [...list, { name: t("set {0}", { 0: n }), description: "", data }];
  datasets.value = next;
  open.value = next.length - 1;
}

function remove(index: number) {
  const list = [...(datasets.value ?? [])];
  list.splice(index, 1);
  datasets.value = list;
  open.value = Math.max(0, Math.min(open.value, list.length - 1));
}

/** Valid JSON, or JSON once its `{{variables}}` are in (`{"id": {{userId}}}`). */
function problemOf(set: Dataset): string {
  if (!set.data.trim()) return "";
  try {
    const value = JSON.parse(set.data.replace(/\{\{[^{}]*\}\}/g, "0"));
    return value && typeof value === "object" && !Array.isArray(value) ? "" : t("The data must be a JSON object.");
  } catch {
    return t("Not valid JSON.");
  }
}

function duplicateName(set: Dataset): boolean {
  return (datasets.value ?? []).filter((d) => d.name.trim() === set.name.trim()).length > 1;
}
</script>

<template>
  <div class="datasets">
    <p class="hint">
      {{ hint }}
    </p>
    <ul v-if="datasets?.length" class="list">
      <li v-for="(set, i) in datasets" :key="i" :class="{ on: open === i }">
        <div class="head" @click="open = i">
          <input
            v-model="set.name"
            class="name"
            :class="{ bad: !set.name.trim() || duplicateName(set) }"
            :placeholder="$t('name')"
            :aria-label="$t('Name of the data set')"
            spellcheck="false"
            @focus="open = i"
          />
          <input
            v-model="set.description"
            class="description"
            :placeholder="$t('description (optional)')"
            :aria-label="$t('Description of the data set')"
            @focus="open = i"
          />
          <button class="ghost small" :title="$t('Remove')" @click.stop="remove(i)">✕</button>
        </div>
        <p v-if="!set.name.trim()" class="problem small">{{ $t("Give it a name to choose it in a flow.") }}</p>
        <p v-else-if="duplicateName(set)" class="problem small">{{ $t("Another data set has this name.") }}</p>
        <template v-if="open === i">
          <CodeEditor v-model="set.data" class="data" language="json" variables @save="emit('save')" />
          <p v-if="problemOf(set)" class="problem small">{{ problemOf(set) }}</p>
        </template>
      </li>
    </ul>
    <p v-else class="empty">{{ $t("No data sets yet: the request is sent with its own values.") }}</p>
    <button class="ghost add" @click="add">{{ $t("+ Add data set") }}</button>
  </div>
</template>

<style scoped>
.datasets {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.hint,
.empty {
  margin: 0;
  color: var(--muted);
  font-size: 13px;
}
.list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.list li {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 8px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.list li.on {
  border-color: var(--accent);
}
.head {
  display: flex;
  gap: 8px;
  align-items: center;
}
.name {
  width: 180px;
  font-weight: 600;
}
.description {
  flex: 1;
  min-width: 0;
}
.bad {
  border-color: var(--m-delete);
}
.data {
  min-height: 140px;
}
.problem {
  margin: 0;
  color: var(--m-delete);
}
.small {
  font-size: 12px;
}
.add {
  align-self: flex-start;
}
</style>
