<script setup>
// The person's other machines: a token each, for the reagent-local that serves it.
import { inject, onMounted, ref, watch } from "vue";
import { del, get, post } from "../lib/api.js";

const live = inject("live");
const machines = ref([]);
const builds = ref([]);
const name = ref("");
const made = ref(null);
const error = ref("");
const origin = location.origin;

async function load() {
  machines.value = await get("/api/machines").catch((e) => ((error.value = e.message), []));
}

async function add() {
  error.value = "";
  try {
    made.value = await post("/api/machines", { name: name.value });
    name.value = "";
    await load();
  } catch (e) {
    error.value = e.message;
  }
}

async function revoke(m) {
  if (!confirm(`Revoke ${m}? Its token stops working.`)) return;
  error.value = "";
  await del(`/api/machines/${encodeURIComponent(m)}`).catch((e) => (error.value = e.message));
  if (made.value?.name === m) made.value = null;
  await load();
}

onMounted(async () => {
  await load();
  builds.value = await get("/api/local").catch(() => []);
});
watch(() => live.tick, load);
</script>

<template>
  <div aria-label="machines">
    <p v-if="error" class="err" role="alert">{{ error }}</p>
    <table v-if="machines.length">
      <tr><th>name</th><th>made</th><th>connected</th><th></th></tr>
      <tr v-for="m in machines" :key="m.name">
        <td class="hi">{{ m.name }}</td>
        <td class="dim">{{ new Date(m.created * 1000).toLocaleString() }}</td>
        <td class="dim">{{ m.connected ? `now (reagent-local ${m.connected.version}, ${m.connected.os} ${m.connected.arch})` : m.last_seen ? new Date(m.last_seen * 1000).toLocaleString() : "never" }}</td>
        <td><button @click="revoke(m.name)">revoke</button></td>
      </tr>
    </table>
    <div v-if="builds.length" class="dim">reagent-local for: <template v-for="(b, i) in builds" :key="b">{{ i ? ", " : "" }}<a :href="`/api/local/${b}`" download="reagent-local">{{ b }}</a></template></div>
    <form class="row" @submit.prevent="add">
      <input v-model="name" placeholder="a name (laptop)" aria-label="machine name" required />
      <button type="submit">add a machine</button>
    </form>
    <div v-if="made" class="err" aria-label="new machine token">
      the token for <span class="hi">{{ made.name }}</span> (shown only now): <code>{{ made.token }}</code>
      <div class="dim">on {{ made.name }}: <code>reagent-local login {{ origin }}</code> asks for it; then <code>reagent-local add --project &lt;id&gt;</code> in a project's folder, and <code>reagent-local serve</code> (<code>install</code>: always)</div>
    </div>
  </div>
</template>
