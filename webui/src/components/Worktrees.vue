<script setup>
// A project's persistent worktrees: named, long-lived checkouts tasks start in.
import { onMounted, ref, watch } from "vue";
import { del, get, post, put } from "../lib/api.js";
import { ago } from "../lib/format.js";
import MachinePicker from "./MachinePicker.vue";

const props = defineProps({ slug: { type: String, required: true }, sharing: { type: String, default: "shared" }, checkouts: { type: Array, default: () => [] } });
const emit = defineEmits(["changed"]);
const list = ref(null);
const adoptable = ref([]);
const form = ref({ name: "", branch: "", base: "", sharing: "", machine: "server" });
/** A name is one machine's: laptop/next. */
const id = (w) => (w.machine === "server" ? w.name : `${w.machine}/${w.name}`);
const one = (w, more = "") => `${base()}/${encodeURIComponent(w.name)}${more}?machine=${w.machine}`;
const open = ref({});
const merge = ref({});
const busy = ref("");
const said = ref({});
const error = ref("");
const base = () => `/api/projects/${props.slug}/worktrees`;

async function load() {
  try {
    const r = await get(base());
    list.value = r.worktrees;
    adoptable.value = r.adoptable;
    for (const w of list.value) if (open.value[id(w)]) await details(w);
  } catch (e) {
    error.value = e.message;
  }
}

async function details(w) {
  merge.value[id(w)] ??= { strategy: "", message: "" };
  open.value[id(w)] = await get(one(w)).catch((e) => ({ error: e.message }));
}

async function toggle(w) {
  if (open.value[id(w)]) delete open.value[id(w)];
  else await details(w);
}

async function run(what, f) {
  error.value = "";
  busy.value = what;
  try {
    await f();
  } catch (e) {
    error.value = e.message;
  }
  busy.value = "";
  await load();
  emit("changed");
}

const orNull = (s) => (s ? s : null);
const add = () =>
  run("adding", async () => {
    const f = form.value;
    await post(base(), { name: f.name, branch: orNull(f.branch), base: orNull(f.base), sharing: orNull(f.sharing), machine: f.machine });
    form.value = { ...f, name: "", branch: "", base: "", sharing: "" };
  });
const adopt = (a) => {
  const name = prompt(`A name for the worktree on ${a.branch} (${a.path})`, a.branch.replace(/[^A-Za-z0-9._-]/g, "-"));
  if (name) run("adopting", () => post(base(), { name, path: a.path, machine: a.machine }));
};
const setSharing = (w, v) => run(id(w), () => put(one(w), { sharing: orNull(v), machine: w.machine }));
const doMerge = (w) =>
  run(id(w), async () => {
    const m = merge.value[id(w)];
    said.value[id(w)] = (await post(one(w, "/merge"), { strategy: m.strategy || "merge", message: orNull(m.message), machine: w.machine })).merged;
  });
function remove(w) {
  const work = [w.ahead > 0 && `${w.ahead} commit(s) not in ${w.base}`, w.changes > 0 && `${w.changes} uncommitted file(s)`].filter(Boolean);
  const force = !w.adopted && work.length > 0;
  const what = w.adopted ? `Forget ${w.name}? (its folder ${w.path} and branch ${w.branch} stay)` : `Remove ${w.name}: ${w.path} and its branch ${w.branch}?${force ? ` It has ${work.join(" and ")}: they're discarded for good.` : ""}`;
  if (confirm(what)) run(id(w), () => del(`${one(w)}${force ? "&force=true" : ""}`));
}

onMounted(load);
watch(() => props.slug, load);
</script>

<template>
  <div v-if="list" class="stack">
    <p class="dim">Persistent worktrees: a branch checked out apart that tasks start in (picked on "new"). A task there works directly; a worktree it starts branches from it and merges back into it.</p>
    <div v-if="!list.length" class="dim">no persistent worktrees yet</div>
    <div v-for="w in list" :key="id(w)" class="card" :aria-label="`worktree ${id(w)}`">
      <div class="row">
        <button type="button" class="link" :aria-expanded="!!open[id(w)]" @click="toggle(w)">{{ open[id(w)] ? "▾" : "▸" }} <span class="hi">{{ w.name }}</span></button>
        <span v-if="w.machine !== 'server'">on {{ w.machine }}</span>
        <span>{{ w.branch }} → {{ w.base }}</span>
        <span v-if="w.away" class="err">{{ w.machine }} is away</span>
        <span v-else-if="w.missing" class="err">its folder is gone</span>
        <span v-else class="dim">{{ w.ahead ?? "?" }} ahead<span v-if="w.changes">, {{ w.changes }} changed</span><span v-if="w.active"> · {{ w.active }} task(s) there now</span></span>
        <span class="grow"></span>
        <label>sharing
          <select :value="w.sharing ?? ''" :aria-label="`sharing of ${id(w)}`" :disabled="!!busy" @change="setSharing(w, $event.target.value)">
            <option value="">project's ({{ sharing }})</option>
            <option value="shared">shared</option>
            <option value="exclusive">one task at a time</option>
          </select>
        </label>
        <button type="button" :disabled="!!busy || w.away" @click="remove(w)">{{ w.adopted ? "forget" : "remove" }}</button>
      </div>
      <div class="dim">{{ w.path }}<span v-if="w.adopted"> · adopted</span></div>
      <template v-if="open[id(w)]">
        <p v-if="open[id(w)].error" class="err">{{ open[id(w)].error }}</p>
        <template v-else>
          <pre v-if="open[id(w)].status">{{ open[id(w)].status }}</pre>
          <details v-if="open[id(w)].stat">
            <summary>changes against {{ w.base }}: <span class="dim">{{ open[id(w)].stat.trim().split("\n").pop() }}</span></summary>
            <pre>{{ open[id(w)].diff }}</pre>
          </details>
          <div v-else class="dim">no changes against {{ w.base }}</div>
          <form v-if="w.ahead" class="row" @submit.prevent="doMerge(w)">
            <select v-model="merge[id(w)].strategy" :aria-label="`strategy for ${id(w)}`">
              <option value="">merge</option>
              <option value="squash">squash</option>
              <option value="rebase">rebase</option>
            </select>
            <input v-model="merge[id(w)].message" class="grow" :placeholder="`Merge ${w.branch} (${w.name})`" :aria-label="`merge message for ${id(w)}`" />
            <button type="submit" :disabled="!!busy">merge into {{ w.base }}</button>
          </form>
          <h4>tasks</h4>
          <div v-if="!open[id(w)].tasks.length" class="dim">none yet</div>
          <div v-for="t in open[id(w)].tasks" :key="t.id">
            <a :href="`#/task/${t.id}`">{{ t.title }}</a> <span class="dim">{{ t.state }} · {{ ago(t.created) }} ago<span v-if="t.parent"> · subtask</span></span>
          </div>
        </template>
      </template>
      <p v-if="said[id(w)]" class="dim">{{ said[id(w)] }}</p>
    </div>

    <form class="row" @submit.prevent="add">
      <input v-model="form.name" placeholder="name" aria-label="worktree name" required />
      <MachinePicker v-model="form.machine" :checkouts="checkouts" />
      <input v-model="form.branch" placeholder="branch (default: the name)" aria-label="worktree branch" />
      <input v-model="form.base" placeholder="base (default: the folder's branch)" aria-label="worktree base" />
      <select v-model="form.sharing" aria-label="worktree sharing">
        <option value="">project's sharing</option>
        <option value="shared">shared</option>
        <option value="exclusive">one task at a time</option>
      </select>
      <button type="submit" :disabled="!!busy">{{ busy === "adding" ? "making…" : "make a worktree" }}</button>
    </form>
    <template v-if="adoptable.length">
      <h4>worktrees git has</h4>
      <div v-for="a in adoptable" :key="`${a.machine}:${a.path}`" class="row">
        <span>{{ a.branch }}</span> <span v-if="a.machine !== 'server'">on {{ a.machine }}</span> <span class="dim">{{ a.path }}</span>
        <button type="button" :disabled="!!busy" @click="adopt(a)">adopt</button>
      </div>
    </template>
    <p v-if="error" class="err" role="alert">{{ error }}</p>
  </div>
  <p v-else-if="error" class="err" role="alert">{{ error }}</p>
</template>
