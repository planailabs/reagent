<script setup>
// A sweep's proposal: tasks to resume (with a message) or worktrees to drop; tick and apply.
import { onMounted, ref, watch } from "vue";
import { get, post } from "../lib/api.js";
import { markdown } from "../lib/markdown.js";

const props = defineProps({ task: { type: Object, required: true } });
const emit = defineEmits(["read"]);
const proposal = ref(null);
const chosen = ref([]);
const results = ref([]);
const error = ref("");

async function load() {
  proposal.value = await get(`/api/tasks/${props.task.id}/sweep`).catch((e) => ((error.value = e.message), null));
  // Dropping a worktree throws work away: never ticked for you.
  chosen.value = (proposal.value?.items ?? []).map((it) => it.type === "resume");
  emit("read", proposal.value);
}

async function apply() {
  error.value = "";
  const items = proposal.value.items.filter((_, i) => chosen.value[i]);
  if (!items.length) return;
  try {
    results.value = await post("/api/sweeper/apply", { items });
  } catch (e) {
    error.value = e.message;
  }
}

onMounted(load);
watch(() => props.task.state, load);
</script>

<template>
  <section v-if="proposal" class="proposal card" aria-label="sweep proposal">
    <h3>proposal</h3>
    <p v-if="error" class="err" role="alert">{{ error }}</p>
    <div class="md" v-html="markdown(proposal.note)"></div>
    <p v-if="!proposal.items.length" class="dim">nothing to decide</p>
    <div v-for="(it, i) in proposal.items" :key="i" class="item" :aria-label="`item ${i + 1}`">
      <div class="row">
        <label><input v-model="chosen[i]" type="checkbox" :aria-label="`take item ${i + 1}`" /> <span class="hi">{{ it.type === "resume" ? "resume" : "drop the worktree (its work is discarded) of" }}</span></label>
        <a :href="`#/task/${it.task}`">{{ it.task.slice(0, 8) }}</a>
      </div>
      <div class="dim">{{ it.why }}</div>
      <textarea v-if="it.type === 'resume'" v-model="it.message" rows="3" :aria-label="`message ${i + 1}`" placeholder="what to tell it (the answer, for a question)"></textarea>
    </div>
    <button v-if="proposal.items.length" type="button" @click="apply">do the ticked ones</button>
    <div v-for="(r, i) in results" :key="i" :class="r.ok ? 'dim' : 'err'">{{ r.ok ? `✓ ${r.done}` : `✗ ${r.error}` }}</div>
  </section>
  <p v-else-if="task.state === 'done'" class="err" role="alert">{{ error || "Its report has no proposal that can be read." }}</p>
</template>
