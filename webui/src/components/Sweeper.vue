<script setup>
// The sweeper's settings: when it runs, what counts as old; run it now.
import { onMounted, ref } from "vue";
import { get, post, put } from "../lib/api.js";

const status = ref(null);
const s = ref(null);
const msg = ref("");

async function load() {
  status.value = await get("/api/sweeper").catch((e) => ((msg.value = e.message), null));
  s.value = status.value ? { ...status.value.settings, profile: status.value.settings.profile ?? "" } : null;
}

async function save() {
  msg.value = "";
  try {
    status.value = await put("/api/sweeper", { ...s.value, older_than_days: Number(s.value.older_than_days), profile: s.value.profile || null });
    msg.value = "saved";
  } catch (e) {
    msg.value = e.message;
  }
}

async function runNow() {
  msg.value = "";
  try {
    const t = await post("/api/sweeper/run", {});
    location.hash = `#/task/${t.id}`;
  } catch (e) {
    msg.value = e.message;
  }
}

const when = (t) => (t ? new Date(t * 1000).toLocaleString() : "never");
onMounted(load);
</script>

<template>
  <form v-if="s" class="stack" aria-label="sweeper" @submit.prevent="save">
    <span class="dim">A task in no project that, on its schedule, looks through old tasks left waiting, failed, paused, queued or with work in their worktree. It cancels those a newer task superseded or that no longer serve a purpose, and proposes resuming the rest: you tick what goes on.</span>
    <div class="row">
      <label><input v-model="s.enabled" type="checkbox" aria-label="sweeper on" /> on</label>
      <label>schedule <input v-model="s.expr" size="12" aria-label="sweeper schedule" /></label>
      <label>time zone <input v-model="s.tz" size="14" aria-label="sweeper time zone" /></label>
      <label>old after <input v-model="s.older_than_days" size="4" inputmode="decimal" aria-label="old after days" /> days</label>
      <label>profile <input v-model="s.profile" size="10" placeholder="default" aria-label="sweeper profile" /></label>
    </div>
    <textarea v-model="s.prompt" rows="3" placeholder="e.g. Never cancel tasks of the infra project." aria-label="sweeper instructions"></textarea>
    <div class="row">
      <button type="submit">save</button>
      <button type="button" @click="runNow">sweep now</button>
      <span class="dim">next: {{ s.enabled ? when(status.next_run) : "off" }} · last: {{ when(status.last_run) }}</span>
      <a v-if="status.last_task" :href="`#/task/${status.last_task.id}`">the last sweep ({{ status.last_task.state }})</a>
    </div>
    <p v-if="msg" :class="msg === 'saved' ? 'dim' : 'err'" role="status">{{ msg }}</p>
  </form>
</template>
