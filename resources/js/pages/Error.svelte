<script lang="ts">
  let { error }: { error: { status: number; message: string } } = $props();
</script>

<main class="page">
  <header class="directory-header">
    <h1>Homelab Console</h1>
  </header>
  <p role="alert">{error.status}: {error.message}</p>
  <a href="/">Back to the console</a>
</main>
