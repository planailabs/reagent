<script setup>
// Where the person is signed in outside a browser: reagent-local's terminal interface.
import { onMounted, ref } from "vue";
import { del, get } from "../lib/api.js";

const devices = ref([]);
const error = ref("");

async function load() {
  devices.value = await get("/api/devices").catch((e) => ((error.value = e.message), []));
}

async function revoke(d) {
  if (!confirm(`Sign out ${d}?`)) return;
  await del(`/api/devices/${encodeURIComponent(d)}`).catch((e) => (error.value = e.message));
  await load();
}

onMounted(load);
</script>

<template>
  <div v-if="devices.length" aria-label="terminals">
    <h2>terminals <span class="dim">(signed in as you with <code>reagent-local</code>)</span></h2>
    <p v-if="error" class="err" role="alert">{{ error }}</p>
    <table>
      <tr><th>name</th><th>signed in</th><th>last used</th><th></th></tr>
      <tr v-for="d in devices" :key="d.name">
        <td class="hi">{{ d.name }}</td>
        <td class="dim">{{ new Date(d.created * 1000).toLocaleString() }}</td>
        <td class="dim">{{ d.last_used ? new Date(d.last_used * 1000).toLocaleString() : "never" }}</td>
        <td><button @click="revoke(d.name)">sign out</button></td>
      </tr>
    </table>
  </div>
</template>
