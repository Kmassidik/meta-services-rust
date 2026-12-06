<script lang="ts">
  // The Find machines page after the network scan was removed: the one way to add a computer
  // that is not in the list yet is its address and SSH port (Add a machine, "Add by address").
  let { onConnect }: { onConnect: (host?: string) => void } = $props()
</script>

<section class="add">
  <div class="top">
    <div>
      <h2>Find machines</h2>
      <p class="muted">Type the address of the computer you want to add. Every machine MetaService already knows is on the Machines list.</p>
    </div>
    <div class="actions">
      <button class="btn green" type="button" data-add-by-address onclick={() => onConnect()} title="For a computer that is not on this network: type its address and SSH port.">Add by address</button>
    </div>
  </div>
</section>

<style>
  .add { display: grid; gap: 16px; }
  .actions { display: flex; gap: 8px; flex-wrap: wrap; }
  .top { display: flex; justify-content: space-between; align-items: flex-end; gap: 16px; flex-wrap: wrap; }
  h2 { font-size: 20px; }
</style>
