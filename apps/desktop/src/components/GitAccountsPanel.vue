<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { t } from "../i18n";
import { backend, type GitAccount, type GitDeviceStart, type GitProvider, type GitShared } from "../workspace";

/** Git accounts (several per provider) and the repositories shared with each one. */
const emit = defineEmits<{ close: []; opened: [root: string]; changed: [] }>();

const accounts = ref<GitAccount[]>([]);
const problem = ref("");
const busy = ref("");
const available = computed(() => !!backend.gitAccounts);

const PROVIDERS: { id: GitProvider; name: string; host: string }[] = [
  { id: "github", name: "GitHub", host: "github.com" },
  { id: "gitlab", name: "GitLab", host: "gitlab.com" },
  { id: "bitbucket", name: "Bitbucket", host: "bitbucket.org" },
  { id: "gitea", name: "Gitea / Forgejo", host: "" },
];
const providerName = (p: GitProvider) => PROVIDERS.find((x) => x.id === p)?.name ?? p;

// ---- add an account
const adding = ref(false);
const form = ref({ provider: "github" as GitProvider, host: "github.com", token: "", email: "", gitUsername: "" });
function pickProvider(p: GitProvider) {
  form.value.provider = p;
  form.value.host = PROVIDERS.find((x) => x.id === p)?.host ?? "";
}
const tokenUrl = computed(() => {
  const host = form.value.host.trim().replace(/^https?:\/\//, "").replace(/\/.*$/, "") || "github.com";
  switch (form.value.provider) {
    case "github":
      return `https://${host}/settings/tokens/new?scopes=repo,read:user,user:email&description=Pulpo`;
    case "gitlab":
      return `https://${host}/-/user_settings/personal_access_tokens?name=Pulpo&scopes=api,read_user,read_repository,write_repository`;
    case "bitbucket":
      return "https://id.atlassian.com/manage-profile/security/api-tokens";
    default:
      return `https://${host}/user/settings/applications`;
  }
});
const tokenHelp = computed(() => {
  switch (form.value.provider) {
    case "github":
      return t("A classic token with the repo scope (it also lets Pulpo see your invitations).");
    case "gitlab":
      return t("A personal access token with api, read_repository and write_repository.");
    case "bitbucket":
      return t("An Atlassian API token with access to Bitbucket; also your Atlassian e-mail.");
    default:
      return t("An access token with permission to read and write repositories.");
  }
});

function openLink(url: string) {
  if (backend.openLink) void backend.openLink(url);
  else window.open(url, "_blank", "noopener");
}

async function load() {
  if (!backend.gitAccounts) return;
  try {
    accounts.value = await backend.gitAccounts();
  } catch (e) {
    problem.value = String(e);
  }
}
onMounted(load);

// ---- sign in without a token: Git Credential Manager, or a code (device flow)
const gcm = ref<{ version: string; githubAccounts: string[] } | null>(null);
const device = ref({ github: false, gitlab: false });
const otherUser = ref("");
onMounted(async () => {
  try {
    gcm.value = (await backend.gitCredentialManager?.()) ?? null;
    device.value = (await backend.gitDeviceAvailable?.()) ?? device.value;
  } catch {
    /* only the token then */
  }
});
const isGithubCom = computed(() => form.value.provider === "github" && /^(https?:\/\/)?github\.com\/?$/i.test(form.value.host.trim() || "github.com"));
/** Accounts the Credential Manager already keeps and Pulpo does not have yet. */
const gcmAccounts = computed(() =>
  isGithubCom.value ? (gcm.value?.githubAccounts ?? []).filter((u) => !accounts.value.some((a) => a.provider === "github" && a.login === u)) : [],
);
const canDevice = computed(() => (form.value.provider === "github" && device.value.github) || (form.value.provider === "gitlab" && device.value.gitlab));

async function connect(username: string | null) {
  busy.value = "browser";
  problem.value = "";
  try {
    const f = form.value;
    const account = await backend.gitAccountConnect!(f.provider, f.host, username);
    adding.value = false;
    otherUser.value = "";
    await load();
    note.value = t("Added {0}.", { 0: `${account.login} · ${account.host}` });
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

const code = ref<GitDeviceStart | null>(null);
let pollTimer: ReturnType<typeof setTimeout> | undefined;
function stopCode() {
  clearTimeout(pollTimer);
  code.value = null;
  if (busy.value === "code") busy.value = "";
}
onBeforeUnmount(stopCode);

async function startCode() {
  problem.value = "";
  busy.value = "code";
  try {
    const f = form.value;
    const started = await backend.gitDeviceStart!(f.provider, f.host);
    code.value = started;
    try {
      await navigator.clipboard.writeText(started.userCode);
    } catch {
      /* they can read it */
    }
    openLink(started.verificationUriComplete || started.verificationUri);
    const deadline = Date.now() + started.expiresIn * 1000;
    let wait = started.interval;
    const tick = async () => {
      if (!code.value) return;
      if (Date.now() > deadline) {
        problem.value = t("The code expired: start again.");
        stopCode();
        return;
      }
      try {
        const r = await backend.gitDevicePoll!(f.provider, f.host, started.deviceCode);
        if (r.state === "done" && r.account) {
          stopCode();
          adding.value = false;
          await load();
          note.value = t("Added {0}.", { 0: `${r.account.login} · ${r.account.host}` });
          emit("changed");
          return;
        }
        if (r.state === "slowDown") wait += 5;
        pollTimer = setTimeout(tick, wait * 1000);
      } catch (e) {
        problem.value = String(e);
        stopCode();
      }
    };
    pollTimer = setTimeout(tick, wait * 1000);
  } catch (e) {
    problem.value = String(e);
    busy.value = "";
  }
}

const sourceLabel = (a: GitAccount) =>
  a.source === "credentialManager" ? t("Credential Manager") : a.source === "oauth" ? t("signed in with a code") : t("token");

async function add() {
  busy.value = "add";
  problem.value = "";
  try {
    const f = form.value;
    const account = await backend.gitAccountAdd!(f.provider, f.host, f.token, f.email || null, f.gitUsername || null);
    form.value.token = "";
    adding.value = false;
    await load();
    note.value = t("Added {0}.", { 0: `${account.login} · ${account.host}` });
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

// ---- the name and e-mail an account commits with
const editing = ref<string | null>(null);
const identity = ref({ name: "", email: "" });
function startEdit(a: GitAccount) {
  editing.value = a.id;
  identity.value = { name: a.name, email: a.email };
  problem.value = "";
}
async function saveIdentity() {
  if (!editing.value) return;
  try {
    const a = await backend.gitAccountIdentity!(editing.value, identity.value.name, identity.value.email);
    editing.value = null;
    await load();
    note.value = t("Commits with {0} now go as {1}.", { 0: a.login, 1: `${a.name} <${a.email}>` });
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
}

const confirmRemove = ref<string | null>(null);
async function remove(id: string) {
  if (confirmRemove.value !== id) {
    confirmRemove.value = id;
    setTimeout(() => (confirmRemove.value = null), 3000);
    return;
  }
  confirmRemove.value = null;
  try {
    await backend.gitAccountRemove!(id);
    if (sharedOf.value === id) sharedOf.value = null;
    await load();
    emit("changed");
  } catch (e) {
    problem.value = String(e);
  }
}

// ---- shared with me
const sharedOf = ref<string | null>(null);
const shared = ref<GitShared | null>(null);
const note = ref("");
const filter = ref("");
const visibleRepos = computed(() => {
  const words = filter.value.toLowerCase().split(/\s+/).filter(Boolean);
  return (shared.value?.repos ?? []).filter((r) => words.every((w) => r.fullName.toLowerCase().includes(w)));
});

async function showShared(id: string) {
  sharedOf.value = id;
  shared.value = null;
  problem.value = "";
  busy.value = "shared";
  try {
    shared.value = await backend.gitShared!(id);
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

async function accept(invitation: number) {
  if (!sharedOf.value) return;
  busy.value = `inv${invitation}`;
  try {
    await backend.gitAcceptInvitation!(sharedOf.value, invitation);
    await showShared(sharedOf.value);
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

async function cloneRepo(url: string, fullName: string) {
  if (!sharedOf.value || !backend.pickFolder) return;
  const parent = await backend.pickFolder();
  if (!parent) return;
  busy.value = `clone${fullName}`;
  problem.value = "";
  try {
    const name = fullName.split("/").pop() || "repo";
    const root = await backend.gitClone!(sharedOf.value, url, parent, name);
    emit("opened", root);
  } catch (e) {
    problem.value = String(e);
  }
  busy.value = "";
}

const sharedAccount = computed(() => accounts.value.find((a) => a.id === sharedOf.value) ?? null);
</script>

<template>
  <div class="backdrop" @click.self="emit('close')">
    <section class="card panel" role="dialog" :aria-label="$t('Git accounts')">
      <header>
        <div>
          <h2>{{ $t("Git accounts") }}</h2>
          <p class="sub">
            {{ $t("Several accounts on GitHub, GitLab, Bitbucket or your company's server. Each collection chooses its own in the Git panel; sign-ins stay in Git Credential Manager or in your system keychain.") }}
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <p v-if="!available" class="note">{{ $t("Git accounts work in the desktop app.") }}</p>
      <template v-else>
        <div class="accounts">
          <p v-if="!accounts.length && !adding" class="muted">{{ $t("No accounts yet: Pulpo uses git's own credentials. Add one to choose per collection.") }}</p>
          <template v-for="a in accounts" :key="a.id">
          <div class="account" :class="{ on: sharedOf === a.id }">
            <span class="provider">{{ providerName(a.provider) }}</span>
            <span class="who">
              <span><b>{{ a.login }}</b> <span class="muted">· {{ a.host }}</span></span>
              <span class="muted small"><template v-if="a.email">{{ a.name }} &lt;{{ a.email }}&gt; · </template>{{ sourceLabel(a) }}</span>
            </span>
            <button class="ghost small" :title="$t('Name and e-mail for commits')" @click="startEdit(a)">{{ $t("Edit") }}</button>
            <button class="ghost small" :disabled="busy === 'shared'" @click="showShared(a.id)">{{ $t("Shared with me") }}</button>
            <button class="ghost small danger-text" @click="remove(a.id)">
              {{ confirmRemove === a.id ? $t("Click again to remove") : $t("Remove") }}
            </button>
          </div>
          <form v-if="editing === a.id" class="identity" @submit.prevent="saveIdentity">
            <label>
              {{ $t("Name for commits") }}
              <input v-model="identity.name" spellcheck="false" />
            </label>
            <label>
              {{ $t("E-mail for commits") }}
              <input v-model="identity.email" spellcheck="false" type="email" />
            </label>
            <p class="muted small">{{ $t("Your provider shows these commits as yours when the e-mail is verified in your account there.") }}</p>
            <span class="row">
              <button type="button" class="ghost" @click="editing = null">{{ $t("Cancel") }}</button>
              <button class="primary">{{ $t("Save") }}</button>
            </span>
          </form>
          </template>
        </div>

        <button v-if="!adding" class="ghost add-btn" @click="adding = true">+ {{ $t("Add account") }}</button>
        <form v-else class="add" @submit.prevent="add">
          <div class="providers">
            <button
              v-for="p in PROVIDERS"
              :key="p.id"
              type="button"
              class="ghost small"
              :class="{ picked: form.provider === p.id }"
              @click="pickProvider(p.id)"
            >
              {{ p.name }}
            </button>
          </div>
          <label>
            {{ $t("Server") }}
            <input v-model="form.host" spellcheck="false" :placeholder="$t('e.g. gitlab.mycompany.com')" />
          </label>

          <div v-if="code" class="code-box">
            <p>{{ $t("Type this code on the page that just opened, and authorize Pulpo:") }}</p>
            <strong class="user-code">{{ code.userCode }}</strong>
            <p class="muted small">
              {{ $t("Copied to the clipboard.") }}
              <button type="button" class="link" @click="openLink(code.verificationUriComplete || code.verificationUri)">{{ code.verificationUri }}</button>
            </p>
            <p class="muted small">{{ $t("Waiting for the authorization…") }}</p>
            <button type="button" class="ghost small" @click="stopCode">{{ $t("Cancel") }}</button>
          </div>

          <template v-else>
            <div v-if="gcm || canDevice" class="ways">
              <p class="way-title">{{ $t("Sign in with the browser") }}</p>
              <template v-if="gcm">
                <div v-if="gcmAccounts.length" class="known">
                  <span class="muted small">{{ $t("Already in your Git Credential Manager:") }}</span>
                  <button v-for="u in gcmAccounts" :key="u" type="button" class="ghost small" :disabled="!!busy" @click="connect(u)">
                    {{ $t("Use {0}", { 0: u }) }}
                  </button>
                </div>
                <span class="row-left">
                  <button type="button" class="primary" :disabled="!!busy" @click="connect(otherUser.trim() || null)">
                    {{ busy === "browser" ? $t("Waiting for the browser…") : $t("Connect with the browser") }}
                  </button>
                  <input v-model="otherUser" class="user" spellcheck="false" :placeholder="$t('user (optional)')" :aria-label="$t('User name to sign in with')" />
                </span>
                <p class="muted small">{{ $t("Through Git Credential Manager {0}, as git does on push: it keeps the sign-in and renews it.", { 0: gcm.version }) }}</p>
              </template>
              <span v-if="canDevice" class="row-left">
                <button type="button" :class="gcm ? 'ghost' : 'primary'" :disabled="!!busy" @click="startCode">{{ $t("Connect with a code") }}</button>
                <span class="muted small">{{ $t("Pulpo shows a code; you type it on the provider's page.") }}</span>
              </span>
              <p class="way-title">{{ $t("Or paste a token") }}</p>
            </div>
          </template>
          <template v-if="!code">
          <label v-if="form.provider === 'bitbucket'">
            {{ $t("Atlassian e-mail") }}
            <input v-model="form.email" spellcheck="false" type="email" />
          </label>
          <label>
            {{ $t("Token") }}
            <input v-model="form.token" type="password" autocomplete="off" spellcheck="false" />
          </label>
          <p class="muted small">
            {{ tokenHelp }}
            <button type="button" class="link" @click="openLink(tokenUrl)">{{ $t("Create one") }}</button>
          </p>
          <details>
            <summary class="muted small">{{ $t("Advanced") }}</summary>
            <label>
              {{ $t("User name for git (if your server needs another one)") }}
              <input v-model="form.gitUsername" spellcheck="false" />
            </label>
          </details>
          <span class="row">
            <button type="button" class="ghost" @click="adding = false">{{ $t("Cancel") }}</button>
            <button class="primary" :disabled="!form.token.trim() || busy === 'add'">
              {{ busy === "add" ? $t("Checking…") : $t("Check and add") }}
            </button>
          </span>
          </template>
        </form>

        <p v-if="note" class="ok small">{{ note }}</p>
        <p v-if="problem" class="problem">{{ problem }}</p>

        <section v-if="sharedOf" class="shared">
          <h3>{{ $t("Shared with {0}", { 0: sharedAccount?.login ?? "" }) }}</h3>
          <p v-if="busy === 'shared'" class="muted">{{ $t("Asking {0}…", { 0: sharedAccount?.host ?? "" }) }}</p>
          <template v-else-if="shared">
            <div v-if="shared.invitations.length" class="invitations">
              <h4>{{ $t("Invitations") }}</h4>
              <div v-for="i in shared.invitations" :key="i.id" class="repo">
                <span class="name">{{ i.fullName }}</span>
                <span class="muted small">{{ $t("from {0}", { 0: i.inviter }) }}</span>
                <button class="primary small" :disabled="busy === `inv${i.id}`" @click="accept(i.id)">{{ $t("Accept") }}</button>
              </div>
            </div>
            <h4>{{ $t("Repositories where you collaborate") }}</h4>
            <input v-if="shared.repos.length > 8" v-model="filter" class="filter" :placeholder="$t('Filter')" spellcheck="false" />
            <p v-if="!shared.repos.length" class="muted">{{ $t("None yet: when someone invites you to a repository, it shows here.") }}</p>
            <div class="repos">
              <div v-for="r in visibleRepos" :key="r.fullName" class="repo">
                <span class="name">{{ r.fullName }}</span>
                <span class="muted small">{{ r.private ? $t("private") : $t("public") }}<template v-if="r.canPush === false"> · {{ $t("read only") }}</template></span>
                <button class="ghost small" :disabled="busy.startsWith('clone')" @click="cloneRepo(r.cloneUrl, r.fullName)">
                  {{ busy === `clone${r.fullName}` ? $t("Cloning…") : $t("Clone and open") }}
                </button>
              </div>
            </div>
          </template>
        </section>
      </template>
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
  z-index: 30;
}
.panel {
  width: min(760px, 94vw);
  max-height: 88vh;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 12px;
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
  margin: 0;
  font-size: 15px;
}
h4 {
  margin: 6px 0 2px;
  font-size: 12px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--muted);
}
.sub,
.note {
  margin: 0;
  color: var(--muted);
}
.muted {
  color: var(--muted);
}
.small {
  font-size: 12px;
}
.accounts,
.repos {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.account,
.repo {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
}
.account.on {
  border-color: var(--accent);
}
.provider {
  font-size: 11px;
  font-weight: 700;
  padding: 2px 8px;
  border-radius: 10px;
  background: var(--surface-2);
}
.who {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
}
.name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  font-weight: 600;
}
.add {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
}
.add label {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 12px;
}
.providers,
.row {
  display: flex;
  gap: 6px;
}
.row {
  justify-content: flex-end;
}
.picked {
  border-color: var(--accent);
  color: var(--accent);
}
.ways {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.way-title {
  margin: 6px 0 0;
  font-size: 12px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--muted);
}
.known,
.row-left {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.user {
  width: 170px;
}
.code-box {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 14px;
  border: 1px dashed var(--accent);
  border-radius: 10px;
  text-align: center;
}
.code-box p {
  margin: 0;
}
.user-code {
  font: 700 28px var(--mono, monospace);
  letter-spacing: 0.15em;
  color: var(--accent);
}
.identity {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: -2px 0 4px;
  padding: 12px;
  border: 1px solid var(--accent);
  border-radius: 8px;
}
.identity label {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 12px;
}
.add-btn {
  align-self: flex-start;
}
.link {
  border: none;
  background: none;
  color: var(--accent);
  cursor: pointer;
  padding: 0;
}
.danger-text {
  color: var(--m-delete);
}
.problem {
  margin: 0;
  padding: 8px 12px;
  border-left: 3px solid var(--m-delete);
  background: var(--surface-2);
}
.ok {
  margin: 0;
  color: var(--m-get);
}
.shared {
  display: flex;
  flex-direction: column;
  gap: 6px;
  border-top: 1px solid var(--border);
  padding-top: 10px;
}
.filter {
  margin-bottom: 4px;
}
.primary.small {
  padding: 3px 10px;
  font-size: 12.5px;
}
</style>
