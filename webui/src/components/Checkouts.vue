<script setup>
// A project's checkouts on the person's other machines: which folder there, and whether its secrets go there.
import { inject, onMounted, ref, watch } from "vue";
import { del, get, put } from "../lib/api.js";

const props = defineProps({ slug: { type: String, required: true } });
const emit = defineEmits(["changed"]);
const live = inject("live");
const list = ref([]);
const machines = ref([]);
const folders = ref([]);
const form = ref({ machine: "", path: "" });
const error = ref("");
const base = () => `/api/projects/${props.slug}/checkouts`;

async function load() {
  try {
    list.value = (await get(base())).filter((c) => c.machine !== "server");
    machines.value = await get("/api/machines");
  } catch (e) {
    error.value = e.message;
  }
}

async function run(f) {
  error.value = "";
  try {
    await f();
  } catch (e) {
    error.value = e.message;
  }
  await load();
  emit("changed");
}

const add = () =>
  run(async () => {
    await put(`${base()}/${form.value.machine}`, { path: form.value.path });
    form.value = { machine: "", path: "" };
  });
const secrets = (c, on) => run(() => put(`${base()}/${c.machine}`, { secrets: on }));
const remove = (c) => confirm(`Forget the checkout on ${c.machine}? (its folder ${c.path} stays)`) && run(() => del(`${base()}/${c.machine}`));

onMounted(load);
watch(() => [props.slug, live.tick], load);
watch(
  () => form.value.machine,
  async (m) => (folders.value = m ? await get(`/api/machines/${m}/folders`).catch(() => []) : []),
);
</script>

<template>
  <div v-if="machines.length || list.length" class="stack" aria-label="checkouts">
    <h3>on other machines</h3>
    <div v-for="c in list" :key="c.machine" class="row" :aria-label="`checkout on ${c.machine}`">
      <span class="hi">{{ c.machine }}</span> <span class="dim">{{ c.path }} · {{ c.connected ? "connected" : "away" }}</span>
      <span class="grow"></span>
      <label title="off: commands there run without them"><input type="checkbox" :checked="c.secrets" :aria-label="`secrets on ${c.machine}`" @change="secrets(c, $event.target.checked)" /> its commands get the project's secrets</label>
      <button type="button" @click="remove(c)">forget</button>
    </div>
    <form v-if="machines.some((m) => !list.some((c) => c.machine === m.name))" class="row" @submit.prevent="add">
      <select v-model="form.machine" aria-label="checkout machine" required>
        <option value="" disabled>a machine</option>
        <option v-for="m in machines.filter((m) => !list.some((c) => c.machine === m.name))" :key="m.name" :value="m.name" :disabled="!m.connected">{{ m.name }}{{ m.connected ? "" : " (away)" }}</option>
      </select>
      <input v-model="form.path" class="grow" list="checkout-folders" placeholder="the project's folder there" aria-label="checkout folder" required />
      <datalist id="checkout-folders"><option v-for="f in folders" :key="f.path" :value="f.path" /></datalist>
      <button type="submit">add a checkout</button>
    </form>
    <span class="dim">or there, in the folder: <code>reagent-local add --project {{ slug }}</code></span>
    <p v-if="error" class="err" role="alert">{{ error }}</p>
  </div>
</template>
