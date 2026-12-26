<script setup>
import { markdown } from "../lib/markdown.js";
import { inject, onMounted, ref, watch } from "vue";
import { get, post } from "../lib/api.js";
import { ago } from "../lib/format.js";
import TaskRow from "./TaskRow.vue";

const live = inject("live");
const inbox = ref(null);
const active = ref([]);
const error = ref("");

async function load() {
  try {
    inbox.value = await get("/api/inbox");
    active.value = (await get("/api/tasks?active=true")).filter((t) => t.state !== "waiting" || t.wait?.kind === "machine");
  } catch (e) {
    error.value = e.message;
  }
}

async function approveTrigger(t, approved, always = false) {
  await post(`/api/triggers/${t.project}/${t.name}/approve`, { approved, always }).catch((e) => (error.value = e.message));
  await load();
}

async function approveService(v, approved, always = false) {
  await post(`/api/services/${v.project}/${v.name}/approve`, { approved, always }).catch((e) => (error.value = e.message));
  await load();
}

async function seen(n) {
  const top = inbox.value?.notifications?.[0]?.id;
  const body = n ? { id: n.id } : top ? { upto: top } : null;
  if (body) await post("/api/notifications/seen", body).catch((e) => (error.value = e.message));
  await load();
}

onMounted(load);
watch(() => live.tick, load);
</script>

<template>
  <section>
    <h2>waiting for you</h2>
    <p v-if="error" class="err">{{ error }}</p>
    <div v-if="inbox && !inbox.waiting.length && !inbox.failed.length && !inbox.triggers?.length && !inbox.services?.length" class="dim">nothing waits for you</div>
    <TaskRow v-for="t in inbox?.waiting ?? []" :key="t.id" :t="t" project />
    <TaskRow v-for="t in inbox?.failed ?? []" :key="t.id" :t="t" project />
    <div v-for="tr in inbox?.triggers ?? []" :key="`${tr.project}/${tr.name}`" class="err wait" :aria-label="`trigger ${tr.name} approval`">
      <div>trigger <a :href="`#/project/${tr.project}/triggers`" class="hi">{{ tr.name }}</a> in {{ tr.project }} (by {{ tr.made_by }}) wants to run:</div>
      <pre>{{ tr.script }}</pre>
      <div class="row">
        <button @click="approveTrigger(tr, true)">allow this script</button>
        <button @click="approveTrigger(tr, true, true)">always allow</button>
        <button @click="approveTrigger(tr, false)">deny</button>
      </div>
    </div>
    <div v-for="v in inbox?.services ?? []" :key="`${v.project}/${v.name}`" class="err wait" :aria-label="`service ${v.name}`">
      <template v-if="v.state.asking">
        <div>service <a :href="`#/project/${v.project}/services`" class="hi">{{ v.name }}</a> in {{ v.project }} (by {{ v.made_by }}) wants to run:</div>
        <pre>{{ v.state.command }}</pre>
        <div class="row">
          <button @click="approveService(v, true)">allow this command</button>
          <button @click="approveService(v, true, true)">always allow</button>
          <button @click="approveService(v, false)">deny</button>
        </div>
      </template>
      <div v-else>service <a :href="`#/project/${v.project}/services`" class="hi">{{ v.name }}</a> in {{ v.project }} failed {{ v.state.failures }} in a row: {{ v.state.last_error }}<span v-if="v.state.repair"> · <a :href="`#/task/${v.state.repair}`">repair task</a></span></div>
    </div>
    <h2>going on</h2>
    <div v-if="!active.length" class="dim">no task is running</div>
    <TaskRow v-for="t in active" :key="t.id" :t="t" project />
    <h2 class="row">notifications <button v-if="inbox?.notifications?.length" @click="seen()">mark all seen</button></h2>
    <div v-if="!inbox?.notifications?.length" class="dim">none new</div>
    <details v-for="n in inbox?.notifications ?? []" :key="n.id" class="note" :aria-label="`notification ${n.title}`">
      <summary>
        <span class="dim">{{ ago(n.at) }} · {{ n.kind }}</span>
        <a v-if="n.task" :href="`#/task/${n.task}`" class="hi">{{ n.title }}</a>
        <span v-else class="hi">{{ n.title }}</span>
        <span class="grow"></span>
        <button @click.prevent="seen(n)">mark seen</button>
      </summary>
      <div class="dim md" v-html="markdown(n.body)"></div>
    </details>
  </section>
</template>
