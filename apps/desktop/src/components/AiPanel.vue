<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { backend, type Workspace } from "../workspace";

const props = defineProps<{ workspace: Workspace }>();
const live = defineModel<boolean>("live", { required: true });
const emit = defineEmits<{ close: [] }>();

/** How the AI starts Pulpo: the app itself on the desktop, the command line elsewhere. */
const server = ref<{ command: string; args: string[] }>({ command: "pulpo", args: ["mcp", "-w", props.workspace.root] });
const copied = ref("");

onMounted(async () => {
  try {
    if (backend.mcpCommand) server.value = await backend.mcpCommand(props.workspace.root);
  } catch {
    /* keep the command line */
  }
});

const quote = (text: string) => (/[\s"]/.test(text) ? `"${text.replace(/"/g, '\\"')}"` : text);
const line = computed(() => [server.value.command, ...server.value.args].map(quote).join(" "));

/** `{ "<key>": { "pulpo": { … } } }` with the server on one line, short enough to read. */
const config = (key: string, entry: object) =>
  `{\n  "${key}": {\n    "pulpo": ${JSON.stringify(entry).replace(/":/g, '": ').replace(/,"/g, ', "')}\n  }\n}`;

const allClients = computed(() => [
  { id: "claude", name: "Claude Code", hint: "", text: `claude mcp add pulpo -- ${line.value}` },
  { id: "codex", name: "Codex CLI", hint: "", text: `codex mcp add pulpo -- ${line.value}` },
  {
    id: "vscode",
    name: "VS Code (Copilot)",
    hint: ".vscode/mcp.json",
    text: config("servers", { type: "stdio", ...server.value }),
  },
  {
    id: "json",
    name: "Cursor, Windsurf, Gemini CLI, Claude Desktop…",
    hint: "mcpServers",
    text: config("mcpServers", server.value),
  },
]);

/** `ai.client` of pulpo.yaml names the app the team uses: it goes first, marked. */
const recommended = computed(() => {
  const want = (props.workspace.aiClient ?? "").trim().toLowerCase();
  if (!want) return "";
  return allClients.value.find((c) => c.id === want || c.name.toLowerCase().includes(want))?.id ?? "";
});
const clients = computed(() =>
  [...allClients.value].sort((a, b) => Number(b.id === recommended.value) - Number(a.id === recommended.value)),
);

async function copy(id: string, text: string) {
  try {
    await navigator.clipboard.writeText(text);
    copied.value = id;
    setTimeout(() => (copied.value = copied.value === id ? "" : copied.value), 1500);
  } catch {
    /* clipboard unavailable: the text can be selected by hand */
  }
}
</script>

<template>
  <div class="backdrop" @click.self="emit('close')" @keydown.esc="emit('close')">
    <section class="card ai" role="dialog" :aria-label="$t('Your AI')">
      <header>
        <div>
          <h2>{{ $t("Your AI") }}</h2>
          <p class="muted small">
            {{ $t("Pulpo works with the AI you already use: any app that speaks MCP. It can read, run and edit this collection; secret values are never shown to it.") }}
          </p>
        </div>
        <button class="close-x" :title="$t('Close')" @click="emit('close')"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" /></svg></button>
      </header>

      <h3>{{ $t("1. Connect your AI") }}</h3>
      <p class="muted small">{{ $t("Add Pulpo once to the AI you use, with the line or the settings below.") }}</p>
      <div v-for="c in clients" :key="c.id" class="client" :class="{ recommended: c.id === recommended }">
        <div class="client-head">
          <strong>{{ c.name }}</strong>
          <span v-if="c.id === recommended" class="badge">{{ $t("Recommended for this collection") }}</span>
          <span v-if="c.hint" class="muted small"><code>{{ c.hint }}</code></span>
          <button class="ghost small" @click="copy(c.id, c.text)">{{ copied === c.id ? $t("Copied") : $t("Copy") }}</button>
        </div>
        <pre>{{ c.text }}</pre>
      </div>

      <h3>{{ $t("2. Let your AI see the app") }}</h3>
      <label class="toggle">
        <input v-model="live" type="checkbox" :disabled="!backend.liveStart" />
        <span>{{ $t("Let my AI see the app") }}</span>
      </label>
      <p class="muted small">
        {{ $t("Your AI then also sees what is on screen: the open request with its unsaved edits, the environment, the last responses and the last flow run; and it can show you a request or a flow. Only on this computer, and secret values stay hidden.") }}
      </p>
      <p v-if="!backend.liveStart" class="note">{{ $t("Only in the desktop app.") }}</p>
      <p v-else-if="live" class="on">
        {{ $t("On. Ask your AI things like “why does this request fail?” or “check the flow I just ran”.") }}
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
.ai {
  width: min(760px, 100%);
  display: flex;
  flex-direction: column;
  gap: 8px;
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
h3 {
  margin: 10px 0 0;
  font-size: 13px;
}
.small {
  font-size: 12px;
  margin: 0;
}
.client {
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 6px 8px;
}
.client-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.client-head button {
  margin-left: auto;
}
pre {
  margin: 6px 0 0;
  font-size: 12px;
  white-space: pre-wrap;
  word-break: break-all;
  user-select: text;
}
.toggle {
  display: flex;
  align-items: center;
  gap: 8px;
  font-weight: 600;
}
.on {
  color: var(--ok, #2e7d32);
  font-size: 12px;
  margin: 0;
}
.note {
  font-size: 12px;
  margin: 0;
}
.client.recommended {
  border-color: var(--accent);
}
.badge {
  font-size: 11px;
  padding: 1px 7px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--accent) 18%, transparent);
  color: var(--accent);
}
</style>
