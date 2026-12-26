<script setup>
// Which machine a task works on: shown when its project has more than the server's checkout.
defineProps({ checkouts: { type: Array, required: true } });
const machine = defineModel({ type: String, required: true });
</script>

<template>
  <label v-if="checkouts.some((c) => c.machine !== 'server')">on
    <select v-model="machine" aria-label="machine">
      <option v-if="!checkouts.some((c) => c.machine === machine)" :value="machine" disabled>a machine</option>
      <option v-for="c in checkouts" :key="c.machine" :value="c.machine" :disabled="!c.connected">{{ c.machine === "server" ? "the server" : c.machine }}{{ c.connected ? "" : " (away)" }}</option>
    </select>
  </label>
</template>
