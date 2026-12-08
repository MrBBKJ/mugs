<script lang="ts">
  import Icon from './Icon.svelte';
  import { api } from './api';

  const version = api.version().catch(() => '?');
</script>

<div class="cards">
  <div class="head">
    <span class="logo" aria-hidden="true"><Icon name="logo" size={28} stroke={1.75} /></span>
    <div>
      <h3>Mugs</h3>
      <p>Menedżer sesji SSH, Telnet i RDP</p>
    </div>
  </div>

  <section class="set" aria-label="Informacje o programie">
    <div class="set-row"><span class="name">Wersja</span><span class="value">{#await version}…{:then v}{v}{/await}</span></div>
    <div class="set-row"><span class="name">Autor</span><span class="value">Bartosz Kosmowski</span></div>
    <div class="set-row"><span class="name">Licencja</span><span class="value">MIT lub Apache 2.0</span></div>
  </section>
</div>

<style>
  .head { display: flex; align-items: center; gap: var(--space-4); padding: var(--space-2) 0; }
  /* The sidebar's logo tile, larger. */
  .logo {
    flex: none; width: 48px; height: 48px; display: grid; place-items: center; border-radius: var(--radius-lg);
    background: var(--accent); color: var(--on-accent);
  }
  h3 { margin: 0; font-size: var(--text-lg); font-weight: 600; }
  p { margin: 0; color: var(--fg-muted); }
  .value { font-family: var(--font-ui); font-size: inherit; }
</style>
