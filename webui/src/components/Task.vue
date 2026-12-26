<script setup>
import { computed, inject, onMounted, ref, watch } from "vue";
import { del, get, post, put } from "../lib/api.js";
import { ago, budget, glyph, messageText, money, toolName, waitText } from "../lib/format.js";
import { sections } from "../lib/transcript.js";
import { markdown } from "../lib/markdown.js";
import TaskRow from "./TaskRow.vue";
import Jobs from "./Jobs.vue";
import Terminal from "./Terminal.vue";
import Proposal from "./Proposal.vue";
import SweepProposal from "./SweepProposal.vue";

const props = defineProps({ id: { type: String, required: true } });
const config = ref(null);
const switchTo = ref("");
async function switchProfile() {
  if (!switchTo.value) return;
  if ((await act("profile", { profile: switchTo.value })) !== undefined) switchTo.value = "";
}
const live = inject("live");
const t = ref(null);
const tr = ref(null);
const diff = ref(null);
const msg = ref("");
const answerText = ref("");
const approveReason = ref("");
const rejectText = ref("");
const raiseForm = ref({ tokens: "", cost: "", minutes: "" });
const error = ref("");
const tab = ref("transcript");
const waitOpen = ref(true);
const reportsOpen = ref(true);
/** Reports folded one by one (by index); unfolded: the last, and those opened. */
const folded = ref({});
const isFolded = (i) => folded.value[i] ?? i < reports.value.length - 1;
/** A design task's report without its proposal's block (the proposal shows it). */
const designReport = ref(null);
/** Every report, oldest first; a failure's is in the failed box, a design's last without its block. */
const reports = computed(() => {
  const all = (t.value?.reports ?? []).map((r) => ({ ...r }));
  if (t.value?.state === "failed") all.pop();
  else if (designReport.value != null && all.length) all[all.length - 1].content = designReport.value;
  return all.filter((r) => r.content);
});
/** Something waits for the person: a call to approve, a question, a merge, the budget. */
const waiting = computed(() => !!call.value || ["question", "merge", "budget"].includes(t.value?.wait?.kind));
const ptys = ref([]);
/** What the call evaluator judged about its calls, newest first. */
const evaluations = ref([]);
const verdict = (e) => (e.source === "error" ? "couldn't judge" : e.source === "static" ? "static check" : e.approved ? "approves" : "rejects");
/** Foreground commands the task waits for: each with its last lines, to move to the background when stuck. */
const fg = ref([]);
const now = ref(Date.now() / 1000);
setInterval(() => (now.value = Date.now() / 1000), 1000);
const term = ref(null);

async function load() {
  try {
    t.value = await get(`/api/tasks/${props.id}`);
    if (t.value.agent) tr.value = await get(`/api/tasks/${props.id}/transcript?full=true`).catch(() => tr.value);
    diff.value = t.value.worktree ? await get(`/api/tasks/${props.id}/diff`).catch(() => null) : null;
    ptys.value = await get(`/api/tasks/${props.id}/ptys`).catch(() => []);
    evaluations.value = await get(`/api/tasks/${props.id}/evaluations`).catch(() => []);
    const running = (await get(`/api/tasks/${props.id}/jobs`).catch(() => [])).filter((j) => j.fg && !j.backgrounded && j.ended == null);
    fg.value = await Promise.all(running.map(async (j) => ({ ...j, tail: (await get(`/api/jobs/${j.id}/output?tail=5`).catch(() => ({ text: [] }))).text.map((l) => l.text).join("\n") })));
  } catch (e) {
    error.value = e.message;
  }
}

async function toBackground(j) {
  error.value = "";
  await post(`/api/jobs/${j.id}/background`).catch((e) => (error.value = e.message));
  await load();
}

const took = (s) => (s < 60 ? `${Math.floor(s)}s` : s < 3600 ? `${Math.floor(s / 60)}m ${Math.floor(s % 60)}s` : `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`);

async function act(path, body = {}) {
  error.value = "";
  try {
    const r = await post(`/api/tasks/${props.id}/${path}`, body);
    await load();
    return r;
  } catch (e) {
    error.value = e.message;
  }
}

/** A new task from this one's start (same prompt, profile, kind, skills, budget, persistent worktree): its own conversation and worktree. */
async function cloneTask() {
  error.value = "";
  try {
    const { project, title, prompt, profile, kind, skills, budget, home, machine } = t.value;
    const n = await post("/api/tasks", { project, title, prompt, profile, kind, skills, budget, worktree: home ?? "", machine });
    location.hash = `#/task/${n.id}`;
  } catch (e) {
    error.value = e.message;
  }
}

function cancelTask() {
  if (confirm("Cancel this task (and its commands)?")) act("cancel");
}

async function send() {
  if (!msg.value.trim()) return;
  if (await act("message", { text: msg.value }) !== undefined) msg.value = "";
}

/** Queued messages: edited or cancelled until they're being delivered. */
const editing = ref(null);
const shown = (text) => text.replace(/^\[from the person\] /, "");
async function saveQueued() {
  error.value = "";
  try {
    await put(`/api/tasks/${props.id}/queued/${editing.value.id}`, { text: editing.value.text });
    editing.value = null;
  } catch (e) {
    error.value = e.message;
  }
  await load();
}
async function cancelQueued(m) {
  error.value = "";
  try {
    await del(m ? `/api/tasks/${props.id}/queued/${m.id}` : `/api/tasks/${props.id}/queued`);
  } catch (e) {
    error.value = e.message;
  }
  await load();
}

async function decide(body) {
  if (await act("approve", { call_id: call.value.id, reason: approveReason.value.trim() || undefined, ...body }) !== undefined) approveReason.value = "";
}

async function answer(text) {
  if (await act("answer", { text }) !== undefined) answerText.value = "";
}

async function openTerminal() {
  try {
    const p = await post(`/api/tasks/${props.id}/ptys`, {});
    ptys.value = await get(`/api/tasks/${props.id}/ptys`);
    term.value = p.id;
    tab.value = "terminals";
  } catch (e) {
    error.value = e.message;
  }
}

const wm = computed(() => Object.entries(live.wm[props.id] ?? t.value?.working_memory ?? {}));
const todos = computed(() => live.todos[props.id] ?? t.value?.todos ?? []);
const todoMark = (s) => ({ in_progress: "[~]", done: "[x]", cancelled: "[-]" })[s] ?? "[ ]";
const streaming = computed(() => (t.value?.agent ? live.streams[t.value.agent] : ""));
const call = computed(() => t.value?.wait?.kind === "approval" ? t.value.wait.call : null);
const args = computed(() => {
  try {
    return JSON.stringify(JSON.parse(call.value?.function?.arguments || "{}"), null, 2);
  } catch {
    return call.value?.function?.arguments;
  }
});

onMounted(async () => {
  load();
  config.value = await get("/api/config").catch(() => null);
});
// Another task: the last one's proposal report (designReport) isn't its.
watch(() => props.id, () => ((designReport.value = null), load()));
watch(() => live.tasks[props.id], (x) => x && ((t.value = { ...t.value, ...x }), load()));
watch(() => (t.value?.agent ? live.agentTick[t.value.agent] : 0), () => load());
</script>

<template>
  <section v-if="t">
    <!-- What it waits for: pinned on top, foldable -->
    <div v-if="waiting" class="pinned" aria-label="waits for you">
      <div class="row">
        <span class="hi grow">waits for you: {{ waitText(t) || t.wait?.kind || "approval" }}</span>
        <button :aria-label="waitOpen ? 'fold' : 'unfold'" :title="waitOpen ? 'fold it to this line' : 'show it'" @click="waitOpen = !waitOpen">{{ waitOpen ? "▴" : "▾" }}</button>
      </div>
      <template v-if="waitOpen">
      <div v-if="call" class="err wait" aria-label="approval">
        <div>wants to run <span class="hi">{{ toolName(call.function.name) }}</span></div>
        <pre>{{ args }}</pre>
        <div v-if="t.wait.evaluation" class="dim" aria-label="the evaluator's verdict">
          the evaluator {{ verdict(t.wait.evaluation) }}<span v-if="t.wait.evaluation.reasoning">: {{ t.wait.evaluation.reasoning }}</span>
          <span v-if="t.wait.evaluation.reason"> · the task's reason: {{ t.wait.evaluation.reason }}</span>
        </div>
        <div class="row">
          <input v-model="approveReason" class="grow" placeholder="why (optional): the task reads it" aria-label="reason" />
          <button @click="decide({ approved: true })">allow once</button>
          <button title="adds a rule allowing this tool with this command" @click="decide({ approved: true, always: true })">always allow this</button>
          <button @click="decide({ approved: false })">deny</button>
        </div>
      </div>
      <div v-if="t.wait?.kind === 'question'" class="err wait" aria-label="question">
        <div class="hi">{{ t.wait.question }}</div>
        <div class="row">
          <button v-for="o in t.wait.options ?? []" :key="o" @click="answer(o)">{{ o }}</button>
          <template v-if="t.origin === 'design'">
            <button title="no preference: it decides" @click="answer('No preference: you decide.')">you decide</button>
            <button title="no more questions" @click="answer('Enough questions: propose now with what you know.')">propose now</button>
          </template>
        </div>
        <form class="row" @submit.prevent="answer(answerText)">
          <input v-model="answerText" class="grow" placeholder="your answer" aria-label="answer" />
          <button type="submit">answer</button>
        </form>
      </div>
      <div v-if="t.wait?.kind === 'merge'" class="err wait" aria-label="merge">
        <div>ready to merge <span class="hi">{{ t.wait.branch }}</span> into <span class="hi">{{ t.wait.base }}</span> ({{ t.wait.ahead }} commits, {{ t.wait.strategy }})</div>
        <pre class="dim">{{ t.wait.stat }}</pre>
        <div v-if="t.wait.review" aria-label="review"><div>the reviewer:</div><div class="md" v-html="markdown(t.wait.review)"></div></div>
        <div class="row">
          <button @click="act('merge', { merge: true })">merge</button>
          <input v-model="rejectText" class="grow" placeholder="what to change first" aria-label="send back" />
          <button @click="act('merge', { merge: false, message: rejectText })">send back</button>
          <button @click="tab = 'diff'">see the diff</button>
        </div>
      </div>
      <div v-if="t.wait?.kind === 'budget'" class="err wait" aria-label="budget">
        <div>over its budget: {{ t.wait.tokens }} tokens, {{ money(t.wait.cost) }}, {{ t.wait.minutes }} min (budget: {{ JSON.stringify(t.budget) }})</div>
        <form class="row" @submit.prevent="act('raise', budget(raiseForm))">
          raise by
          <label>tokens <input v-model="raiseForm.tokens" size="8" aria-label="more tokens" /></label>
          <label>cost <input v-model="raiseForm.cost" size="6" aria-label="more cost" /></label>
          <label>minutes <input v-model="raiseForm.minutes" size="5" aria-label="more minutes" /></label>
          <button type="submit">raise and go on</button>
        </form>
      </div>
      </template>
    </div>
    <div class="row">
      <span class="glyph big" :title="t.state">{{ glyph(t.state) }}</span>
      <h2 class="title" :class="{ dim: !t.title }">{{ t.title || "untitled task" }}</h2>
      <a v-if="t.project === '_reagent'" href="#/settings" class="dim">reagent (the sweeper)</a>
      <a v-else :href="`#/project/${t.project}`" class="dim">{{ t.project }}</a>
      <span class="dim">{{ t.state }} · {{ t.kind ? `${t.kind} · ` : "" }}{{ t.profile }} · {{ t.tokens }} tokens · {{ money(t.cost) }} · {{ ago(t.created) }} ago · {{ t.origin }}</span>
    </div>
    <div v-if="t.state === 'queued'" class="dim" aria-label="why it's queued">{{ waitText(t) }}</div>
    <div v-if="t.parent" class="dim">subtask of <a :href="`#/task/${t.parent}`">{{ t.parent.slice(0, 8) }}</a></div>
    <div v-if="t.state === 'waiting' && t.wait?.kind === 'machine'" class="err" aria-label="waits for its machine">waits for {{ t.wait.machine }}, which isn't connected: it goes on when it's back (<code>reagent-local serve</code> there)</div>
    <div class="dim">in {{ t.cwd }}<span v-if="t.machine !== 'server'"> on <span class="hi">{{ t.machine }}</span></span><span v-if="t.home"> · persistent worktree <a :href="`#/project/${t.project}/worktrees`">{{ t.home }}</a></span><span v-if="t.worktree"> · worktree {{ t.worktree.branch }} (from {{ t.worktree.base }})</span></div>

    <div class="row controls">
      <button :disabled="!['running', 'waiting'].includes(t.state)" @click="act('pause', { mode: 'quick' })">pause</button>
      <button :disabled="!['running', 'waiting'].includes(t.state)" title="finish this turn, then stop" @click="act('pause', { mode: 'safe' })">pause after this turn</button>
      <button :disabled="t.state !== 'paused'" @click="act('resume')">resume</button>
      <button v-if="t.state === 'queued'" title="past the limits on tasks at once (not past a busy lock: break it on the locks tab)" @click="act('start')">start now</button>
      <button v-if="t.state === 'failed'" @click="act('retry')">retry from the failure</button>
      <button v-if="['done', 'failed', 'cancelled'].includes(t.state)" title="a new task from the same prompt, settings and budget" @click="cloneTask">clone and restart</button>
      <button :disabled="['done', 'cancelled'].includes(t.state)" @click="cancelTask">cancel</button>
      <button @click="openTerminal">open a terminal</button>
      <select v-model="switchTo" aria-label="switch model">
        <option value="">another model…</option>
        <option v-for="p in (config?.profiles ?? []).filter((p) => p.name !== t.profile)" :key="p.name" :value="p.name">{{ p.name }} · {{ p.model }}</option>
      </select>
      <button :disabled="!switchTo" title="the conversation goes on there" @click="switchProfile">switch</button>
    </div>
    <p v-if="error" class="err" role="alert">{{ error }}</p>

    <div v-for="j in fg" :key="j.id" class="card" :aria-label="`foreground command ${j.id}`">
      <div class="row">
        <span class="dim">waits for</span> <code class="grow">{{ j.cmd }}</code>
        <span class="dim">running {{ took(now - j.started) }}</span>
        <button title="the task goes on and gets the job to follow, answer or stop (for a command that looks stuck)" @click="toBackground(j)">move shell to background</button>
      </div>
      <pre v-if="j.tail">{{ j.tail }}</pre>
    </div>

    <div v-if="t.state === 'failed'" class="err wait" aria-label="failed">
      <pre>{{ t.report }}</pre>
      <button @click="act('retry')">retry from the failure</button>
    </div>
    <section v-if="reports.length" class="reports" aria-label="reports">
      <div class="row">
        <span class="dim grow">{{ reports.length === 1 ? "report" : `${reports.length} reports` }}</span>
        <button :aria-label="reportsOpen ? 'fold the reports' : 'unfold the reports'" @click="reportsOpen = !reportsOpen">{{ reportsOpen ? "▴" : "▾" }}</button>
      </div>
      <template v-if="reportsOpen">
        <div v-for="(r, i) in reports" :key="i" class="report" :aria-label="`report ${i + 1}`">
          <div class="row">
            <span class="dim grow">#{{ i + 1 }} · {{ ago(r.at) }} ago</span>
            <button :aria-label="isFolded(i) ? `unfold report ${i + 1}` : `fold report ${i + 1}`" @click="folded[i] = !isFolded(i)">{{ isFolded(i) ? "▾" : "▴" }}</button>
          </div>
          <div v-if="!isFolded(i)" class="md" v-html="markdown(r.content)"></div>
        </div>
      </template>
    </section>
    <Proposal v-if="t.origin === 'design' && t.state === 'done'" :task="t" @read="(p) => (designReport = p ? p.report : null)" />
    <SweepProposal v-if="t.origin === 'sweeper' && t.state === 'done'" :task="t" @read="(p) => (designReport = p ? p.report : null)" />

    <form class="row" @submit.prevent="send">
      <input v-model="msg" class="grow" :placeholder="['done', 'failed'].includes(t.state) ? 'a message goes on with the task' : 'a message (read before its next step)'" aria-label="message" />
      <button type="submit">send</button>
    </form>
    <section v-if="t.queued_messages?.length" class="card stack" aria-label="queued messages">
      <div class="row">
        <span class="dim grow">{{ t.queued_messages.length }} queued, not taken yet (oldest first)</span>
        <button v-if="t.queued_messages.some((m) => m.person && !m.sending)" title="your messages (reagent's own stay)" @click="cancelQueued()">cancel all</button>
      </div>
      <div v-for="m in t.queued_messages" :key="m.id" class="row" :aria-label="`queued ${m.id}`">
        <template v-if="editing?.id === m.id">
          <textarea v-model="editing.text" class="grow" rows="2" aria-label="edit the message"></textarea>
          <button @click="saveQueued">save</button>
          <button @click="editing = null">keep</button>
        </template>
        <template v-else>
          <span class="grow pre">{{ shown(m.text) }}</span>
          <span v-if="m.sending" class="dim">being delivered…</span>
          <span v-else-if="!m.person" class="dim" title="a job's end, a report, an answer: reagent's, not to change">from reagent</span>
          <template v-else>
            <button @click="editing = { id: m.id, text: shown(m.text) }">edit</button>
            <button @click="cancelQueued(m)">cancel</button>
          </template>
        </template>
      </div>
    </section>

    <details v-if="evaluations.length" class="card" aria-label="evaluated calls">
      <summary>evaluator <span class="dim">{{ evaluations.length }} calls judged, {{ evaluations.filter((e) => e.outcome === "refused").length }} refused</span></summary>
      <div v-for="e in evaluations" :key="e.id" :class="{ err: e.outcome === 'refused' }">
        <span class="hi">{{ e.outcome }}</span> {{ e.tool }} <span class="dim">({{ e.risk }}; {{ verdict(e) }})</span> <code class="dim">{{ e.args.length > 160 ? e.args.slice(0, 160) + "…" : e.args }}</code>
        <div v-if="e.reason" class="dim">reason: {{ e.reason }}</div>
        <div v-if="e.reasoning">{{ e.reasoning }}</div>
      </div>
    </details>
    <div v-if="todos.length" class="todos" aria-label="todo list">
      <h2>todo <span class="dim">{{ todos.filter((x) => x.status === "done").length }} of {{ todos.filter((x) => x.status !== "cancelled").length }} done</span></h2>
      <div v-for="x in todos" :key="x.id" :class="['todo', x.status]"><span class="mark">{{ todoMark(x.status) }}</span> {{ x.text }}</div>
    </div>

    <div v-if="t.subtasks?.length">
      <h2>subtasks</h2>
      <TaskRow v-for="k in t.subtasks" :key="k.id" :t="k" />
    </div>

    <nav class="row tabs">
      <a v-for="x in ['transcript', 'jobs', 'terminals', 'diff', 'working memory']" :key="x" href="#" :class="{ on: tab === x }" @click.prevent="tab = x">{{ x }}</a>
    </nav>

    <div v-if="tab === 'transcript' && tr" class="transcript">
      <template v-for="(s, k) in sections(tr.messages, tr.compacted)" :key="k">
        <details v-if="s.compacted" class="compacted">
          <summary>summarised: {{ s.items.length }} messages (a checkpoint in the project's memory)</summary>
          <div class="summary md" v-html="markdown(s.compacted.summary)"></div>
          <div v-for="{ m, i } in s.items" :key="i" :class="['msg', m.role]">
            <div class="who">{{ m.role }}<span v-if="m.tool_call_id"> · {{ m.tool_call_id }}</span></div>
            <div v-if="m.content && m.role !== 'tool'" class="md" v-html="markdown(m.content)"></div>
            <pre v-if="m.role === 'tool' || m.tool_calls?.length">{{ m.role === 'tool' ? m.content : messageText({ tool_calls: m.tool_calls }) }}</pre>
          </div>
        </details>
        <template v-else>
          <div v-for="{ m, i } in s.items" :key="i" :class="['msg', m.role]">
            <div class="who">{{ m.role }}<span v-if="m.tool_call_id"> · {{ m.tool_call_id }}</span></div>
            <div v-if="m.content && m.role !== 'tool'" class="md" v-html="markdown(m.content)"></div>
            <pre v-if="m.role === 'tool' || m.tool_calls?.length">{{ m.role === 'tool' ? m.content : messageText({ tool_calls: m.tool_calls }) }}</pre>
          </div>
        </template>
      </template>
      <div v-if="streaming" class="msg assistant partial">
        <div class="who">assistant · writing</div>
        <div class="md" v-html="markdown(streaming)"></div>
      </div>
    </div>
    <Jobs v-else-if="tab === 'jobs'" :task="id" />
    <div v-else-if="tab === 'terminals'">
      <div class="row">
        <a v-for="p in ptys" :key="p.id" href="#" :class="{ on: term === p.id }" @click.prevent="term = p.id">{{ p.id }} {{ p.cmd || "shell" }}{{ p.alive ? "" : " (ended)" }}</a>
        <span v-if="!ptys.length" class="dim">no terminals</span>
      </div>
      <Terminal v-if="term" :key="term" :pty="term" @closed="(term = null), load()" />
    </div>
    <div v-else-if="tab === 'diff'">
      <p v-if="!diff" class="dim">it doesn't work in a worktree</p>
      <template v-else>
        <pre class="dim">{{ diff.status }}</pre>
        <pre>{{ diff.stat }}</pre>
        <pre class="diff">{{ diff.diff }}</pre>
      </template>
    </div>
    <div v-else-if="tab === 'working memory'">
      <p v-if="!wm.length" class="dim">nothing in its working memory</p>
      <table v-else aria-label="working memory">
        <tr v-for="[k, v] in wm" :key="k"><th>{{ k }}</th><td><pre>{{ typeof v === "string" ? v : JSON.stringify(v, null, 2) }}</pre></td></tr>
      </table>
    </div>
  </section>
  <p v-else-if="error" class="err">{{ error }}</p>
</template>
