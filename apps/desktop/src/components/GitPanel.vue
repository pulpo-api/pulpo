<script setup lang="ts">
import { t } from "../i18n";
import { computed, onMounted, ref, watch } from "vue";
import { backend, type DiffItem, type GitAccount, type GitPanel } from "../workspace";

const props = defineProps<{ root: string; unsaved: number; names: Record<string, string>; collection: string }>();
const emit = defineEmits<{ close: []; open: [id: string]; reload: []; accounts: [] }>();

const panel = ref<GitPanel | null>(null);
const problem = ref("");
const note = ref("");
const busy = ref("");
const message = ref("");
const newBranch = ref("");
const available = computed(() => !!backend.gitPanel);
/** git can take a second or two on Windows: say so instead of showing the old state. */
const refreshing = ref(false);

async function load() {
  if (!backend.gitPanel) return;
  refreshing.value = true;
  try {
    panel.value = await backend.gitPanel(props.root);
    problem.value = "";
  } catch (e) {
    problem.value = String(e);
  } finally {
    refreshing.value = false;
  }
}
onMounted(load);

// ---- the account of this collection (B6.6)
const accounts = ref<GitAccount[]>([]);
const accountId = ref<string | null>(null);
const suggestion = ref<{ id: string; canPush: boolean | null; remote: string } | null>(null);
const current = computed(() => accounts.value.find((a) => a.id === accountId.value) ?? null);
const suggested = computed(() =>
  suggestion.value && suggestion.value.id !== accountId.value ? accounts.value.find((a) => a.id === suggestion.value!.id) ?? null : null,
);

async function loadAccounts() {
  if (!backend.gitAccounts) return;
  try {
    accounts.value = await backend.gitAccounts();
    const id = await backend.gitWorkspaceAccount!(props.root);
    accountId.value = accounts.value.some((a) => a.id === id) ? id : null;
    suggestion.value = accounts.value.length ? await backend.gitAccountSuggest!(props.root).catch(() => null) : null;
  } catch (e) {
    problem.value = String(e);
  }
}
onMounted(loadAccounts);
defineExpose({ loadAccounts });

// ---- a collection without git: create or link a repository and push it (B6.7)
const connect = ref({ account: "", mode: "new" as "new" | "existing", owner: "", name: "", priv: true, url: "", message: "" });
const owners = ref<string[]>([]);
watch(
  () => connect.value.account,
  async (id) => {
    owners.value = [];
    if (!id || !backend.gitAccountOwners) return;
    try {
      owners.value = await backend.gitAccountOwners(id);
      connect.value.owner = owners.value[0] ?? "";
    } catch (e) {
      problem.value = String(e);
    }
  },
);
onMounted(() => {
  connect.value.name = props.collection.toLowerCase().replace(/[^a-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "") || "coleccion";
  connect.value.message = t("First version of the collection");
});
watch(accounts, (list) => {
  if (!connect.value.account && list.length) connect.value.account = list[0].id;
});
const canConnect = computed(() =>
  connect.value.message.trim() &&
  (connect.value.mode === "existing" ? !!connect.value.url.trim() : !!connect.value.account && !!connect.value.name.trim()),
);

async function connectRepo() {
  const c = connect.value;
  await run(t("Connect"), async () => {
    let url = c.url.trim();
    if (c.mode === "new") {
      const repo = await backend.gitCreateRepo!(c.account, c.owner, c.name.trim(), c.priv);
      url = repo.cloneUrl;
    }
    const out = await backend.gitConnect!(props.root, url, c.account || null, c.message.trim());
    await loadAccounts();
    return out || t("Pushed.");
  }, true);
}

async function useAccount(id: string | null) {
  try {
    await backend.gitSetWorkspaceAccount!(props.root, id);
    accountId.value = id;
    note.value = id ? t("Pull, push and commit now use {0}.", { 0: current.value?.login ?? "" }) : t("Back to git's own credentials.");
  } catch (e) {
    problem.value = String(e);
  }
}

const changes = computed(() => panel.value?.changes ?? null);
const otherFiles = computed(() => panel.value?.status.files.length ?? 0);
const changedCount = computed(() => {
  const c = changes.value;
  if (!c) return otherFiles.value;
  return c.added.length + c.removed.length + c.changed.length + c.folders.length + c.environments.length + (c.brokenFlows?.length ?? 0);
});
const nothingToCommit = computed(() => (panel.value?.status.files.length ?? 0) === 0);

function where(item: DiffItem): string {
  return item.folder.length ? `${item.folder.join(" / ")} / ` : "";
}

async function run(label: string, work: () => Promise<string | void>, reload = false) {
  busy.value = label;
  problem.value = "";
  note.value = "";
  let failed = "";
  try {
    const out = await work();
    note.value = typeof out === "string" && out ? out.split("\n").slice(-2).join(" ") : `${label}: done.`;
    if (reload) emit("reload");
  } catch (e) {
    failed = String(e);
  }
  await load();
  // Reloading clears old problems; the one of this action stays in sight.
  if (failed) problem.value = failed;
  busy.value = "";
}

function commit() {
  void run("Commit", async () => {
    const id = await backend.gitCommit!(props.root, message.value);
    message.value = "";
    return t("Committed {0}.", { 0: id });
  });
}

function switchTo(branch: string, create = false) {
  if (!branch || (branch === panel.value?.status.branch && !create)) return;
  void run(create ? t("New branch") : t("Switch"), async () => {
    await backend.gitSwitch!(props.root, branch, create);
    newBranch.value = "";
    return t("On {0}.", { 0: branch });
  }, true);
}

const blockedByUnsaved = computed(() =>
  props.unsaved ? t("Save your {0} unsaved request(s) first (Ctrl+S).", { 0: props.unsaved }) : "",
);
</script>

<template>
  <div class="backdrop" @click.self="emit('close')">
    <section class="card panel" role="dialog" :aria-label="$t('Git')">
      <header>
        <div>
          <h2>{{ $t("Git") }} <span v-if="refreshing" class="refreshing muted">{{ $t("Refreshing…") }}</span></h2>
          <p class="which" :title="panel?.remoteUrl ?? root">
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7.5 12 4l8 3.5-8 3.5zM4 12l8 3.5 8-3.5M4 16.5 12 20l8-3.5" /></svg>
            <b>{{ collection }}</b>
            <template v-if="panel?.remote"> · {{ panel.remote }}</template>
          </p>
          <p v-if="panel?.status.repo" class="sub">
            {{ $t("On branch") }} <b>{{ panel.status.branch }}</b>
            <template v-if="panel.status.upstream">
              · {{ panel.status.upstream }}
              <span v-if="panel.status.ahead" :title="$t('Commits to push')">↑{{ panel.status.ahead }}</span>
              <span v-if="panel.status.behind" :title="$t('Commits to pull')">↓{{ panel.status.behind }}</span>
            </template>
            <template v-else> {{ $t("· not pushed yet") }}</template>
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <p v-if="!available" class="note">{{ $t("Git runs in the desktop app (or use") }} <code>pulpo diff</code> {{ $t("in a terminal).") }}</p>
      <section v-else-if="panel && !panel.status.repo" class="connect">
        <h3>{{ $t("Version this collection") }}</h3>
        <p class="muted small">{{ $t("It is not in a git repository yet. Pulpo prepares git in its folder, links a repository and sends a first commit.") }}</p>
        <label>
          {{ $t("Account") }}
          <span class="row">
            <select v-model="connect.account">
              <option value="">{{ $t("git's own credentials") }}</option>
              <option v-for="a in accounts" :key="a.id" :value="a.id">{{ a.login }} · {{ a.host }}</option>
            </select>
            <button class="link small" @click="emit('accounts')">{{ $t("Manage accounts") }}</button>
          </span>
        </label>
        <div class="modes">
          <label class="radio"><input v-model="connect.mode" type="radio" value="new" :disabled="!connect.account" /> {{ $t("Create a new repository") }}</label>
          <label class="radio"><input v-model="connect.mode" type="radio" value="existing" /> {{ $t("Use one that exists") }}</label>
        </div>
        <template v-if="connect.mode === 'new' && connect.account">
          <span class="row">
            <select v-model="connect.owner" :aria-label="$t('Owner')">
              <option v-for="o in owners" :key="o" :value="o">{{ o }}</option>
            </select>
            <span class="muted">/</span>
            <input v-model="connect.name" spellcheck="false" :aria-label="$t('Repository name')" />
            <label class="radio"><input v-model="connect.priv" type="checkbox" /> {{ $t("Private") }}</label>
          </span>
        </template>
        <input
          v-else
          v-model="connect.url"
          spellcheck="false"
          :placeholder="$t('Repository address, e.g. https://github.com/ana/coleccion.git')"
        />
        <label>
          {{ $t("First commit message") }}
          <input v-model="connect.message" spellcheck="false" />
        </label>
        <span class="row end">
          <button class="primary" :disabled="!canConnect || !!busy" @click="connectRepo">
            {{ busy ? $t("Working…") : $t("Connect and push") }}
          </button>
        </span>
      </section>
      <template v-else-if="panel">
        <div class="bar">
          <select
            :value="panel.status.branch"
            :disabled="!!busy || !!blockedByUnsaved"
            :aria-label="$t('Branch')"
            @change="switchTo(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="b in panel.branches" :key="b" :value="b">{{ b }}</option>
          </select>
          <form class="new" @submit.prevent="switchTo(newBranch.trim(), true)">
            <input v-model="newBranch" :placeholder="$t('new-branch')" spellcheck="false" :aria-label="$t('New branch name')" />
            <button class="ghost" :disabled="!newBranch.trim() || !!busy || !!blockedByUnsaved">{{ $t("Create") }}</button>
          </form>
          <span class="grow"></span>
          <button class="ghost" :disabled="!!busy || !!blockedByUnsaved" @click="run('Pull', () => backend.gitPull!(root), true)">
            {{ busy === "Pull" ? $t("Pulling…") : $t("Pull") }}
          </button>
          <button class="ghost" :disabled="!!busy" @click="run('Push', () => backend.gitPush!(root))">
            {{ busy === "Push" ? $t("Pushing…") : $t("Push") }}
          </button>
        </div>
        <p v-if="blockedByUnsaved" class="warn">{{ blockedByUnsaved }}</p>
        <div v-if="backend.gitAccounts" class="account-bar">
          <span class="muted">{{ $t("Account") }}</span>
          <select :value="accountId ?? ''" :aria-label="$t('Git account of this collection')" @change="useAccount(($event.target as HTMLSelectElement).value || null)">
            <option value="">{{ $t("git's own credentials") }}</option>
            <option v-for="a in accounts" :key="a.id" :value="a.id">{{ a.login }} · {{ a.host }}</option>
          </select>
          <span v-if="current" class="muted small">{{ $t("commits as {0}", { 0: current.email ? `${current.name} <${current.email}>` : current.name }) }}</span>
          <button v-if="suggested" class="ghost small" @click="useAccount(suggested.id)">
            {{ suggestion?.canPush ? $t("Use {0} (can push)", { 0: suggested.login }) : $t("Use {0}", { 0: suggested.login }) }}
          </button>
          <span class="grow"></span>
          <button class="link small" @click="emit('accounts')">{{ $t("Manage accounts") }}</button>
        </div>

        <div class="list">
          <p v-if="!changedCount" class="empty">{{ $t("No changes since the last commit.") }}</p>
          <template v-if="changes">
            <div v-for="item in changes.added" :key="`a${item.id}`" class="change">
              <span class="tag add">{{ $t("added") }}</span>
              <code class="method">{{ item.method }}</code>
              <button class="link" @click="emit('open', item.id)">{{ where(item) }}{{ names[item.id] ?? item.name }}</button>
            </div>
            <div v-for="c in changes.changed" :key="`c${c.item.id}`" class="change">
              <span class="tag mod">{{ c.was ? "moved" : "changed" }}</span>
              <code class="method">{{ c.item.method }}</code>
              <button class="link" @click="emit('open', c.item.id)">{{ where(c.item) }}{{ c.item.name }}</button>
              <ul>
                <li v-for="(line, i) in c.changes" :key="i">{{ line }}</li>
              </ul>
            </div>
            <div v-for="item in changes.removed" :key="`r${item.id}`" class="change">
              <span class="tag del">{{ $t("removed") }}</span>
              <code class="method">{{ item.method }}</code>
              <span>{{ where(item) }}{{ item.name }}</span>
            </div>
            <div v-for="(line, i) in [...changes.folders, ...changes.environments]" :key="`f${i}`" class="change">
              <span class="tag mod">{{ $t("changed") }}</span>
              <span>{{ line }}</span>
            </div>
            <div v-for="(line, i) in changes.brokenFlows ?? []" :key="`b${i}`" class="change">
              <span class="tag del">{{ $t("breaks") }}</span>
              <span>⚠ {{ line }}</span>
            </div>
          </template>
          <details v-if="otherFiles" class="files">
            <summary>{{ $t("{0} changed file(s)", { 0: otherFiles }) }}</summary>
            <div v-for="f in panel.status.files" :key="f.path" class="file">
              <span class="state">{{ f.state }}</span> <code>{{ f.path }}</code>
            </div>
          </details>
        </div>

        <form class="commit" @submit.prevent="commit">
          <textarea
            v-model="message"
            rows="2"
            :placeholder="$t('Commit message (what changed in the API calls)')"
            :aria-label="$t('Commit message')"
          ></textarea>
          <button
            class="primary"
            :disabled="!!busy || nothingToCommit || !message.trim() || !!blockedByUnsaved"
            :title="nothingToCommit ? $t('Nothing to commit') : $t('Commit every change of this workspace')"
          >
            {{ busy === "Commit" ? $t("Committing…") : $t("Commit") }}
          </button>
        </form>
      </template>
      <p v-if="problem" class="warn">{{ problem }}</p>
      <p v-if="note" class="ok" role="status">{{ note }}</p>
    </section>
  </div>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  background: rgba(10, 12, 20, 0.45);
  display: grid;
  place-items: center;
  z-index: 10;
}
.panel {
  container-type: inline-size;
  width: min(760px, 94vw);
  max-height: 86vh;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
h2 {
  margin: 0;
  font-size: 17px;
}
.sub,
.note,
.empty,
.warn,
.ok {
  margin: 4px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.warn {
  color: var(--m-post);
  white-space: pre-wrap;
}
.ok {
  color: var(--ok);
}
.bar {
  display: flex;
  gap: 8px;
  align-items: center;
  flex-wrap: wrap;
}
.grow {
  flex: 1;
}
.new {
  display: flex;
  gap: 6px;
}
select,
input,
textarea {
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--surface-2);
  padding: 6px 8px;
  font-family: var(--mono);
  font-size: 13px;
  outline: none;
  min-width: 0;
}
textarea {
  flex: 1;
  resize: vertical;
  font-family: inherit;
}
.list {
  overflow: auto;
  min-height: 120px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.change {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 8px;
  font-size: 13px;
}
.change ul {
  flex-basis: 100%;
  margin: 0 0 0 76px;
  padding-left: 14px;
  color: var(--muted);
  font-size: 12px;
}
.tag {
  width: 62px;
  font-size: 11px;
  text-transform: uppercase;
  font-weight: 600;
}
.tag.add {
  color: var(--m-get);
}
.tag.mod {
  color: var(--m-post);
}
.tag.del {
  color: var(--m-delete);
}
.method {
  font-size: 11px;
  color: var(--muted);
  width: 54px;
}
.link {
  background: none;
  border: none;
  padding: 0;
  color: var(--accent);
  cursor: pointer;
  font-size: 13px;
  text-align: left;
}
.link:hover {
  text-decoration: underline;
}
.files {
  font-size: 12px;
  color: var(--muted);
}
.file .state {
  display: inline-block;
  width: 70px;
}
.commit {
  display: flex;
  gap: 8px;
  align-items: flex-end;
}
@container (max-width: 520px) {
  .change ul {
    margin-left: 0;
  }
}
.account-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  font-size: 13px;
}
.account-bar .small {
  font-size: 12px;
}
.account-bar .link {
  border: none;
  background: none;
  color: var(--accent);
  cursor: pointer;
}
.which {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0 0 4px;
  font-size: 13px;
  color: var(--muted);
}
.which b {
  color: var(--text);
}
.which svg {
  width: 15px;
  height: 15px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.6;
  stroke-linejoin: round;
}
.connect {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
}
.connect h3 {
  margin: 0;
  font-size: 15px;
}
.connect label {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 12.5px;
}
.connect .row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.connect .row.end {
  justify-content: flex-end;
}
.connect .modes {
  display: flex;
  gap: 16px;
}
.connect .radio {
  flex-direction: row;
  align-items: center;
  gap: 6px;
}
.connect .small {
  font-size: 12px;
}
.refreshing {
  font-size: 12px;
  font-weight: 400;
  margin-left: 6px;
  animation: pulse 1.2s ease-in-out infinite;
}
@keyframes pulse {
  50% {
    opacity: 0.4;
  }
}
</style>
