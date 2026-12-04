<script setup lang="ts">
declare const __UNRELEASED__: { released: string; changes: string } | null

/** `page` sets the banner in the width of a page without a sidebar, such as the home page. */
defineProps<{ page?: boolean }>()

const unreleased = __UNRELEASED__
</script>

<template>
  <p v-if="unreleased" class="unreleased" :class="{ page }" role="note">
    These docs describe <code>main</code>, which has changes that are not released yet. See
    <a :href="unreleased.released">the docs of the latest release</a> or
    <a :href="unreleased.changes">the changes since it</a>.
  </p>
</template>

<style scoped>
.unreleased {
  margin: 0 0 24px;
  padding: 12px 16px;
  border: 1px solid var(--vp-c-warning-3);
  border-radius: 8px;
  background: var(--vp-c-warning-soft);
  color: var(--vp-c-text-1);
  font-size: 14px;
  line-height: 1.6;
}

.unreleased.page {
  max-width: 1152px;
  margin: 16px auto 0;
}

@media (max-width: 1199px) {
  .unreleased.page {
    margin: 16px 24px 0;
  }
}

@media (max-width: 639px) {
  .unreleased.page {
    margin: 16px 16px 0;
  }
}

.unreleased a {
  color: var(--vp-c-warning-1);
  text-decoration: underline;
}
</style>
