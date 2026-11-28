<script setup lang="ts">
import type { Span } from "../markdown";

defineProps<{ spans: Span[] }>();
</script>

<!-- Text only: the AI's words never become HTML. -->
<template>
  <template v-for="(s, i) in spans" :key="i">
    <strong v-if="s.kind === 'bold'">{{ s.text }}</strong>
    <em v-else-if="s.kind === 'italic'">{{ s.text }}</em>
    <code v-else-if="s.kind === 'code'" class="md-code">{{ s.text }}</code>
    <!-- A link the AI wrote is not followed on a click: its address is shown, to copy. -->
    <span v-else-if="s.kind === 'link'" class="md-link">{{ s.text }} <span class="md-href">({{ s.href }})</span></span>
    <template v-else>{{ s.text }}</template>
  </template>
</template>

<style scoped>
.md-code {
  font-family: var(--mono);
  font-size: 0.92em;
  padding: 0 4px;
  border-radius: 4px;
  background: var(--bg);
  border: 1px solid var(--border);
}
.md-link {
  color: var(--accent);
}
.md-href {
  color: var(--muted);
  font-family: var(--mono);
  font-size: 0.85em;
  user-select: text;
}
</style>
