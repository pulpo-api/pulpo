<script setup lang="ts">
import { t } from "../i18n";
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import CodeEditor from "./CodeEditor.vue";
import { backend, type EachRun, type FlowPlanNode, type FlowStepEvent, type Flow } from "../workspace";

const props = defineProps<{ root: string; flowId: string; environmentId: string; environmentName: string }>();
const emit = defineEmits<{ close: []; open: [requestId: string]; changed: []; deleted: [] }>();

const flow = ref<Flow | null>(null);
const nodes = ref<FlowPlanNode[]>([]);
const view = ref<"diagram" | "yaml">("diagram");
const yaml = ref("");
const savedYaml = ref("");
const problem = ref("");
const note = ref("");
const running = ref(false);
const states = ref<Record<string, FlowStepEvent>>({});
const selectedPath = ref("");
const confirmDelete = ref(false);
const dragFrom = ref<number | null>(null);
const dropOn = ref<number | null>(null);
/** Data sets chosen for steps inside subflows: for this run only (their flow keeps its own). */
const choices = ref<Record<string, string>>({});
/** Step path → data set of the last run ("" = the request's values), kept as it ran. */
const ranWith = ref<Record<string, string>>({});
let unlisten: (() => void) | null = null;

async function load() {
  try {
    const flows = await backend.listFlows!(props.root);
    flow.value = flows.find((f) => f.id === props.flowId) ?? null;
    nodes.value = await backend.flowPlan!(props.root, props.flowId);
    yaml.value = savedYaml.value = await backend.flowYaml!(props.root, props.flowId);
    problem.value = "";
  } catch (e) {
    problem.value = String(e);
  }
}
onMounted(async () => {
  await load();
  unlisten = (await backend.onFlowStep?.((event) => {
    states.value = { ...states.value, [event.path]: event };
    if (event.state !== "running" && event.state !== "skipped" && !selectedPath.value.startsWith("pinned:")) {
      selectedPath.value = event.path;
    }
  })) ?? null;
});
onUnmounted(() => unlisten?.());
watch(() => props.flowId, load);

const broken = computed(() => nodes.value.filter((n) => n.problem));
const requestCount = computed(() => nodes.value.filter((n) => n.kind === "request" || n.kind === "wait" || n.kind === "push").length);
const done = computed(() => Object.values(states.value).filter((s) => s.state === "passed" || s.state === "failed"));
const failed = computed(() => done.value.some((s) => s.state === "failed"));
const totalMs = computed(() => done.value.reduce((sum, s) => sum + (s.report?.response?.durationMs ?? 0), 0));
const selected = computed(() => {
  const path = selectedPath.value.replace("pinned:", "");
  return { node: nodes.value.find((n) => n.path === path) ?? null, event: states.value[path] ?? null };
});

async function run() {
  if (!backend.runFlow) return;
  running.value = true;
  problem.value = "";
  note.value = "";
  states.value = {};
  selectedPath.value = "";
  eachRuns.value = null;
  ranWith.value = Object.fromEntries(nodes.value.filter((n) => n.kind === "request").map((n) => [n.path, datasetOf(n)]));
  try {
    const report = await backend.runFlow(props.root, props.flowId, props.environmentId, choices.value);
    note.value = report.passed ? t("Flow passed.") : t("Flow failed: see the red step.");
  } catch (e) {
    problem.value = String(e);
  }
  running.value = false;
}

// ---- "run with each data set": one user per set of a step, all at once
const eachSteps = computed(() => nodes.value.filter((n) => n.kind === "request" && (n.datasets?.length ?? 0) > 1));
const eachStep = ref("");
watch(
  eachSteps,
  (list) => {
    if (!list.some((n) => n.path === eachStep.value)) eachStep.value = list[0]?.path ?? "";
  },
  { immediate: true },
);
const eachRuns = ref<EachRun[] | null>(null);
/** The data set whose run the diagram shows. */
const eachShown = ref("");

async function runEach() {
  if (!backend.runFlowEach || !eachStep.value) return;
  running.value = true;
  problem.value = "";
  note.value = "";
  states.value = {};
  selectedPath.value = "";
  eachRuns.value = null;
  try {
    const runs = await backend.runFlowEach(props.root, props.flowId, props.environmentId, choices.value, eachStep.value);
    eachRuns.value = runs;
    note.value = t("{0}/{1} data sets passed.", { 0: runs.filter((r) => r.report?.passed).length, 1: runs.length });
    const first = runs.find((r) => !r.report?.passed) ?? runs[0];
    if (first) showEach(first);
  } catch (e) {
    problem.value = String(e);
  }
  running.value = false;
}

/** Puts one user's run on the diagram. */
function showEach(run: EachRun) {
  eachShown.value = run.dataset;
  selectedPath.value = "";
  ranWith.value = Object.fromEntries(
    nodes.value.filter((n) => n.kind === "request").map((n) => [n.path, n.path === eachStep.value ? run.dataset : datasetOf(n)]),
  );
  states.value = Object.fromEntries((run.report?.steps ?? []).map((s) => [s.path, s]));
  const failing = run.report?.steps.find((s) => s.state === "failed");
  if (failing) selectedPath.value = failing.path;
}

function eachProblem(run: EachRun): string {
  if (run.error) return run.error;
  const failing = run.report?.steps.find((s) => s.state === "failed");
  return failing ? t("fails at step {0}", { 0: failing.path }) : "";
}

async function saveYaml() {
  try {
    flow.value = await backend.saveFlowYaml!(props.root, props.flowId, yaml.value);
    await load();
    note.value = "Saved.";
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
}

async function remove() {
  if (!confirmDelete.value) {
    confirmDelete.value = true;
    return;
  }
  await backend.deleteFlow!(props.root, props.flowId);
  emit("deleted");
}

/** Top-level steps move by dragging; their index is the first part of the path. */
function topIndex(node: FlowPlanNode): number | null {
  return node.depth === 0 ? Number(node.path) - 1 : null;
}

function onDragStart(node: FlowPlanNode, event: DragEvent) {
  dragFrom.value = topIndex(node);
  event.dataTransfer?.setData("text/plain", node.path);
}

function onDragOver(node: FlowPlanNode, event: DragEvent) {
  const to = topIndex(node);
  if (dragFrom.value === null || to === null) return;
  event.preventDefault();
  dropOn.value = to;
}

async function onDrop(node: FlowPlanNode) {
  const from = dragFrom.value;
  const to = topIndex(node);
  dragFrom.value = dropOn.value = null;
  if (from === null || to === null || from === to || !backend.moveFlowStep) return;
  try {
    flow.value = await backend.moveFlowStep(props.root, props.flowId, from, to);
    states.value = {};
    await load();
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
}

function datasetOf(node: FlowPlanNode): string {
  return choices.value[node.path] ?? node.dataset ?? "";
}

/** The data set shown for a step: what it ran with once it ran, else what it will use. */
function shownDataset(node: FlowPlanNode): { name: string; ran: boolean } {
  const ran = !!states.value[node.path] && node.path in ranWith.value;
  return { name: ran ? ranWith.value[node.path] : datasetOf(node), ran };
}

/** A step of this flow keeps its choice in the flow file (and so in git and CI); a step
 * of a subflow only changes this run. */
async function chooseDataset(node: FlowPlanNode, dataset: string) {
  const index = topIndex(node);
  if (index === null || !backend.setFlowStepDataset) {
    choices.value = { ...choices.value, [node.path]: dataset };
    return;
  }
  try {
    flow.value = await backend.setFlowStepDataset(props.root, props.flowId, index, dataset);
    await load();
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
}

function stateOf(node: FlowPlanNode): string {
  if (node.kind === "missing") return "broken";
  if (node.kind === "flow") return "group";
  return states.value[node.path]?.state ?? "pending";
}

function statusText(node: FlowPlanNode): string {
  const event = states.value[node.path];
  const r = event?.report;
  if (!event) return "";
  const round = event.iteration ? `${event.iteration} · ` : "";
  if (event.state === "running") return `${round}${event.note ?? "running…"}`;
  if (event.state === "skipped") return event.note ? `skipped · ${event.note}` : "skipped";
  const extra = event.note ? ` · ${event.note}` : "";
  if (r?.response) return `${round}${r.response.status} · ${r.response.durationMs} ms${extra}`;
  if (r?.error) return round + (r.error.message ?? "error");
  return `${round}${event.note ?? event.state}`;
}

function failureOf(event: FlowStepEvent | null): string {
  const r = event?.report;
  if (!r) return event?.state === "failed" ? (event.note ?? "") : "";
  const test = r.tests.find((t) => !t.passed);
  if (test) return `${test.name}: ${test.error ?? "failed"}`;
  if (r.scriptErrors.length) return r.scriptErrors[0];
  return r.error?.message ?? "";
}

function prettyBody(body: string): string {
  try {
    return JSON.stringify(JSON.parse(body), null, 2).slice(0, 6000);
  } catch {
    return body.slice(0, 6000);
  }
}
</script>

<template>
  <section class="flow">
    <header>
      <div class="title">
        <span class="kicker">{{ $t("Flow") }}</span>
        <h2>{{ flow?.name ?? flowId }}</h2>
        <p v-if="flow?.description" class="muted">{{ flow.description }}</p>
        <p class="muted small">
          {{ requestCount }} {{ requestCount === 1 ? "step" : "steps" }} · <code>flows/{{ flowId }}.flow.yaml</code>
        </p>
      </div>
      <div class="actions">
        <div class="switch" role="tablist">
          <button :class="{ on: view === 'diagram' }" role="tab" @click="view = 'diagram'">{{ $t("Diagram") }}</button>
          <button :class="{ on: view === 'yaml' }" role="tab" @click="view = 'yaml'">YAML</button>
        </div>
        <button
          class="primary"
          :disabled="running || !!broken.length || !requestCount"
          :title="`Run with ${environmentName || $t('no environment')}`"
          @click="run"
        >
          {{ running ? $t("Running…") : "▶ Run" }}
        </button>
        <select v-if="eachSteps.length > 1" v-model="eachStep" :disabled="running" :title="$t('Step whose data sets to run with')">
          <option v-for="n in eachSteps" :key="n.path" :value="n.path">{{ n.path }} · {{ n.name }}</option>
        </select>
        <button
          v-if="eachSteps.length && backend.runFlowEach"
          :disabled="running || !!broken.length"
          :title="$t('Run the flow once per data set of step {0}, all at once', { 0: eachStep })"
          @click="runEach"
        >
          {{ $t("▶ Each data set") }}
        </button>
        <button class="ghost danger" :class="{ armed: confirmDelete }" @click="remove">
          {{ confirmDelete ? $t("Click again to delete") : $t("Delete") }}
        </button>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </div>
    </header>

    <p v-if="problem" class="problem">{{ problem }}</p>
    <p v-for="b in broken" :key="b.path" class="problem">{{ $t("Step {0}: {1}", { 0: b.path, 1: b.problem }) }}</p>
    <p v-if="done.length" class="summary" :class="{ bad: failed }">
      {{ $t("{0}/{1} passed · {2} ms", { 0: done.filter((s) => s.state === "passed").length, 1: requestCount, 2: totalMs }) }}
      <template v-if="environmentName"> · {{ environmentName }}</template>
      <span v-if="note"> · {{ note }}</span>
    </p>
    <p v-else-if="note" class="summary">{{ note }}</p>
    <div v-if="eachRuns" class="each">
      <button
        v-for="r in eachRuns"
        :key="r.dataset"
        class="each-run"
        :class="{ bad: !r.report?.passed, on: eachShown === r.dataset }"
        @click="showEach(r)"
      >
        <span>{{ r.report?.passed ? "✓" : "✗" }}</span>
        <b>◆ {{ r.dataset }}</b>
        <span class="muted">{{ $t("· {0} ms", { 0: r.durationMs }) }}</span>
        <span v-if="eachProblem(r)" class="muted">· {{ eachProblem(r) }}</span>
      </button>
    </div>

    <div v-if="view === 'diagram'" class="body">
      <ol class="tree" :aria-label="$t('Steps')">
        <li v-if="!nodes.length" class="empty">
          {{ $t("No steps yet. Right-click a request in the tree →") }} <b>{{ $t("Add to flow…") }}</b>{{ $t(", or write them in the YAML view.") }}
        </li>
        <li
          v-for="node in nodes"
          :key="node.path"
          class="node"
          :class="[
            stateOf(node),
            { chosen: selected.node?.path === node.path, dropping: dropOn === topIndex(node) && dragFrom !== null },
          ]"
          :style="{ marginLeft: `${node.depth * 28}px` }"
          :draggable="node.depth === 0 && !running"
          @dragstart="onDragStart(node, $event)"
          @dragover="onDragOver(node, $event)"
          @dragleave="dropOn = null"
          @drop.prevent="onDrop(node)"
          @dragend="dragFrom = dropOn = null"
        >
          <button
            class="card"
            :title="node.depth === 0 ? $t('Drag to move this step') : undefined"
            @click="selectedPath = node.kind !== 'flow' ? `pinned:${node.path}` : selectedPath"
          >
            <span class="path">{{ node.path }}</span>
            <template v-if="node.kind === 'flow'">
              <span class="sub">{{ $t("↳ flow") }}</span>
              <span class="name">{{ node.name }}</span>
              <span v-if="node.condition" class="chip when">{{ $t("if {0}", { 0: node.condition }) }}</span>
              <span v-if="node.forEach" class="chip loop">{{ $t("for each {0}", { 0: node.forEach }) }}</span>
            </template>
            <template v-else-if="node.kind === 'wait' || node.kind === 'push'">
              <span class="sub">{{ node.kind === "push" ? "🔔" : "⏱" }}</span>
              <span class="name">{{ node.name }}</span>
              <span v-for="v in node.save" :key="v" class="chip">→ {{ v }}</span>
              <span v-if="node.condition" class="chip when">{{ $t("if {0}", { 0: node.condition }) }}</span>
              <span class="status">{{ statusText(node) }}</span>
            </template>
            <template v-else>
              <span class="method" :class="node.method.toLowerCase()">{{ node.method || "?" }}</span>
              <span class="name">{{ node.name }}</span>
              <span class="url">{{ node.url }}</span>
              <span v-for="v in node.save" :key="v" class="chip">→ {{ v }}</span>
              <span v-if="node.expect" class="chip">{{ $t("expects {0}", { 0: node.expect }) }}</span>
              <span v-if="node.condition" class="chip when">{{ $t("if {0}", { 0: node.condition }) }}</span>
              <span v-if="node.forEach" class="chip loop">{{ $t("for each {0}", { 0: node.forEach }) }}</span>
              <span v-if="node.retry" class="chip loop">{{ $t("retry {0}", { 0: node.retry }) }}</span>
              <span
                v-if="shownDataset(node).name"
                class="chip data"
                :title="shownDataset(node).ran ? $t('Data set this step ran with') : $t('Data set this step will run with')"
              >
                ◆ {{ shownDataset(node).name }}
              </span>
              <span class="status">{{ statusText(node) }}</span>
            </template>
          </button>
          <label v-if="node.kind === 'request' && (node.datasets?.length || node.dataset)" class="dataset">
            <span>{{ $t("Data") }}</span>
            <select
              :value="datasetOf(node)"
              :disabled="running"
              :title="node.depth === 0 ? $t('Saved in the flow') : $t('For this run only: the step belongs to a subflow')"
              @change="chooseDataset(node, ($event.target as HTMLSelectElement).value)"
            >
              <option value="">{{ $t("— the request's values —") }}</option>
              <option v-for="[name, description] in node.datasets ?? []" :key="name" :value="name">
                {{ description ? `${name} · ${description}` : name }}
              </option>
              <option
                v-if="datasetOf(node) && !(node.datasets ?? []).some(([name]) => name === datasetOf(node))"
                :value="datasetOf(node)"
              >
                {{ $t("⚠ {0} (not in the request)", { 0: datasetOf(node) }) }}
              </option>
            </select>
          </label>
        </li>
      </ol>

      <aside v-if="selected.node" class="detail">
        <h3>{{ selected.node.path }} · {{ selected.node.name }}</h3>
        <p class="muted small">
          <code>{{ selected.node.target }}</code>
          <button v-if="selected.node.kind === 'request'" class="link" @click="emit('open', selected.node.target)">
            {{ $t("Open request") }}
          </button>
        </p>
        <p v-if="selected.node.kind === 'request' && (shownDataset(selected.node).name || selected.node.datasets?.length)" class="muted small">
          <template v-if="shownDataset(selected.node).ran">{{ $t("Ran with data set:") }}</template>
          <template v-else>{{ $t("Will run with data set:") }}</template>
          <b class="ds">{{ shownDataset(selected.node).name || $t("— the request's values —") }}</b>
        </p>
        <p v-if="selected.event?.iteration || selected.event?.note" class="muted small">
          <template v-if="selected.event.iteration">{{ $t("Last round {0}", { 0: selected.event.iteration }) }}</template>
          <template v-if="selected.event.iteration && selected.event.note"> · </template>
          {{ selected.event.note }}
        </p>
        <template v-if="selected.event?.report">
          <p v-if="failureOf(selected.event)" class="problem">{{ failureOf(selected.event) }}</p>
          <p v-if="selected.event.report.response" class="muted">
            <b>{{ selected.event.report.response.status }} {{ selected.event.report.response.statusText }}</b>
            {{ $t("· {0} ms", { 0: selected.event.report.response.durationMs }) }}
          </p>
          <div v-if="Object.keys(selected.event.saved ?? {}).length" class="saved">
            <div v-for="(value, key) in selected.event.saved" :key="key">
              <code>{{ key }}</code> = <code>{{ String(value).slice(0, 80) }}</code>
            </div>
          </div>
          <ul v-if="selected.event.report.tests.length" class="tests">
            <li v-for="(t, i) in selected.event.report.tests" :key="i" :class="{ bad: !t.passed }">
              {{ t.passed ? "✓" : "✗" }} {{ t.name }}<template v-if="t.error">: {{ t.error }}</template>
            </li>
          </ul>
          <pre v-if="selected.event.report.response?.bodyIsText">{{
            prettyBody(selected.event.report.response.body)
          }}</pre>
        </template>
        <p v-else-if="selected.node.kind === 'request'" class="muted small">{{ $t("Run the flow to see this step's response.") }}</p>
      </aside>
    </div>

    <div v-else class="yaml">
      <CodeEditor v-model="yaml" language="text" @save="saveYaml" />
      <footer>
        <span class="muted small">
          Steps: <code>- request: &lt;id&gt;</code> (<code>save:</code>, <code>expect: {status}</code>,
          <code>retry: {until, times, every}</code>), <code>- flow: &lt;id&gt;</code>, <code>- push: 30s</code> (<code>contains:</code>, <code>save:</code>, <code>check:</code>) {{ $t("or") }} <code>- wait: 2s</code>{{ $t("; any step can have") }} <code>if: "{{ "{{" }}role}} == admin"</code> {{ $t("and") }} <code>forEach: "{{ "{{" }}ids}}"</code> +
          <code>as: id</code>{{ $t(". Ctrl+S saves.") }}
        </span>
        <button class="ghost" :disabled="yaml === savedYaml" @click="yaml = savedYaml">{{ $t("Discard") }}</button>
        <button class="primary" :disabled="yaml === savedYaml" @click="saveYaml">{{ $t("Save") }}</button>
      </footer>
    </div>
  </section>
</template>

<style scoped>
.flow {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 16px 20px;
  min-height: 0;
  height: 100%;
  container-type: inline-size;
}
header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  flex-wrap: wrap;
}
.kicker {
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.06em;
  color: var(--muted);
}
h2 {
  margin: 2px 0 4px;
  font-size: 19px;
}
h3 {
  margin: 0 0 4px;
  font-size: 14px;
}
.muted {
  color: var(--muted);
  margin: 0;
}
.small {
  font-size: 12px;
}
.actions {
  display: flex;
  gap: 8px;
  align-items: center;
}
.switch {
  display: flex;
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
}
.switch button {
  border: 0;
  background: transparent;
  padding: 6px 12px;
  cursor: pointer;
  color: var(--muted);
}
.switch button.on {
  background: var(--surface-2);
  color: inherit;
}
.problem {
  margin: 0;
  color: var(--m-delete);
  font-size: 13px;
}
.summary {
  margin: 0;
  font-size: 13px;
  color: var(--m-get);
}
.summary.bad {
  color: var(--m-delete);
}
.body {
  display: grid;
  grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr);
  gap: 16px;
  min-height: 0;
  flex: 1;
  overflow: auto;
}
@container (max-width: 760px) {
  .body {
    grid-template-columns: minmax(0, 1fr);
  }
}
.tree {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 0;
}
.node {
  position: relative;
  padding: 0 0 14px 18px;
}
.node::before {
  content: "";
  position: absolute;
  left: 6px;
  top: 0;
  bottom: 0;
  width: 2px;
  background: var(--border);
}
.node:last-child::before {
  bottom: 50%;
}
.node::after {
  content: "";
  position: absolute;
  left: 2px;
  top: 16px;
  width: 10px;
  height: 10px;
  border-radius: 50%;
  background: var(--surface-2);
  border: 2px solid var(--border);
}
.node.passed::after {
  background: var(--m-get);
  border-color: var(--m-get);
}
.node.failed::after,
.node.broken::after {
  background: var(--m-delete);
  border-color: var(--m-delete);
}
.node.running::after {
  border-color: var(--m-put);
}
.node.group::after {
  border-color: var(--accent);
}
.card {
  width: 100%;
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 8px;
  text-align: left;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--surface);
  padding: 8px 10px;
  cursor: pointer;
  color: inherit;
  font: inherit;
}
.dataset {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 4px 0 0 10px;
  font-size: 12px;
  color: var(--muted);
}
.dataset select {
  font-size: 12px;
  padding: 2px 6px;
  max-width: 320px;
}
.node.group .card {
  border-style: dashed;
  background: transparent;
}
.node.chosen .card {
  border-color: var(--accent);
}
.node.failed .card,
.node.broken .card {
  border-color: var(--m-delete);
}
.node.skipped .card {
  opacity: 0.55;
}
.path {
  font-family: var(--mono);
  font-size: 11px;
  color: var(--muted);
}
.sub {
  font-size: 12px;
  color: var(--accent);
}
.method {
  font-family: var(--mono);
  font-size: 11px;
  font-weight: 700;
}
.method.get {
  color: var(--m-get);
}
.method.post {
  color: var(--m-post);
}
.method.put,
.method.patch {
  color: var(--m-put);
}
.method.delete {
  color: var(--m-delete);
}
.name {
  font-weight: 600;
}
.url {
  flex-basis: 100%;
  font-family: var(--mono);
  font-size: 11px;
  color: var(--muted);
  overflow-wrap: anywhere;
}
.chip {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 4px;
  background: var(--surface-2);
  color: var(--muted);
}
.chip.when {
  color: var(--m-put);
}
.chip.loop {
  color: var(--m-patch);
}
.ds {
  margin-left: 4px;
}
.each {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin: 0 0 10px;
}
.each-run {
  display: flex;
  gap: 6px;
  align-items: center;
  font-size: 12px;
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 3px 8px;
  background: var(--surface);
}
.each-run b {
  color: var(--accent);
}
.each-run.bad {
  border-color: var(--m-delete);
}
.each-run.on {
  box-shadow: 0 0 0 2px var(--accent-soft);
}
.chip.data {
  color: var(--accent);
  font-weight: 600;
}
.node[draggable="true"] .card {
  cursor: grab;
}
.node.dropping .card {
  border-color: var(--accent);
  border-style: dashed;
}
.status {
  margin-left: auto;
  font-size: 12px;
  color: var(--muted);
}
.node.passed .status {
  color: var(--m-get);
}
.node.failed .status {
  color: var(--m-delete);
}
.detail {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 10px 12px;
  align-self: start;
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.detail pre {
  margin: 0;
  max-height: 340px;
  overflow: auto;
  background: var(--surface-2);
  border-radius: 6px;
  padding: 8px;
  font: 12px/1.45 var(--mono);
}
.saved {
  font-size: 12px;
}
.tests {
  margin: 0;
  padding-left: 16px;
  font-size: 12px;
  color: var(--m-get);
}
.tests .bad {
  color: var(--m-delete);
}
.link {
  background: none;
  border: none;
  color: var(--accent);
  cursor: pointer;
  font-size: 12px;
  margin-left: 8px;
}
.empty {
  color: var(--muted);
  font-size: 13px;
}
.yaml {
  display: flex;
  flex-direction: column;
  gap: 8px;
  flex: 1;
  min-height: 0;
}
.yaml footer {
  display: flex;
  gap: 8px;
  align-items: center;
  justify-content: flex-end;
}
.yaml footer .muted {
  margin-right: auto;
}
.primary,
.ghost {
  border-radius: 8px;
  padding: 7px 14px;
  cursor: pointer;
  font-weight: 600;
}
.primary {
  border: 0;
  background: var(--accent);
  color: #fff;
}
.ghost {
  border: 1px solid var(--border);
  background: var(--surface);
  color: inherit;
}
.armed {
  border-color: var(--m-delete);
}
button:disabled {
  opacity: 0.55;
  cursor: default;
}
</style>
