import { onDestroy, onMount, tick } from 'svelte';
import { SvelteSet } from 'svelte/reactivity';
import { GLOBAL_GROUP, selectedProxyMember, type GroupView } from './outbound';
import { store } from './store.svelte';

/** Local interaction state shared by the grids in one page or drawer. */
export class ProxyList {
  filter = $state('');
  query = $derived(this.filter.trim().toLowerCase());
  loading = $state(false);
  testingAll = $state(false);
  testing = new SvelteSet<string>();
  flash = $state<string | null>(null);
  reveal = new Map<string, (member: string) => void>();
  private flashTimer?: ReturnType<typeof setTimeout>;

  constructor() {
    onMount(() => {
      if (!store.hasRecentProxies()) void this.reload();
    });
    onDestroy(() => clearTimeout(this.flashTimer));
  }

  async reload(): Promise<void> {
    if (this.loading) return;
    this.loading = true;
    try {
      await Promise.all([store.refreshProxies(true), new Promise((resolve) => setTimeout(resolve, 580))]);
    } finally {
      this.loading = false;
    }
  }

  async test(names: string[], all = false): Promise<void> {
    if (!names.length || this.testingAll || names.some((name) => this.testing.has(name))) return;
    if (all) this.testingAll = true;
    for (const name of names) this.testing.add(name);
    try {
      const map = await store.testNodeDelays(names);
      if (all && map) store.notify('ok', '已测速 ' + Object.keys(map).length + ' 个节点');
    } finally {
      for (const name of names) this.testing.delete(name);
      if (all) this.testingAll = false;
    }
  }

  async locate(group: GroupView): Promise<void> {
    // GLOBAL hides nested groups. Reveal the selected leaf when available.
    const current = group.name === GLOBAL_GROUP
      ? selectedProxyMember(store.proxyCatalog, group.name) ?? group.entry.now
      : group.entry.now;
    if (!current) return;
    if (!current.toLowerCase().includes(this.query)) this.filter = '';
    clearTimeout(this.flashTimer);
    this.flash = current;
    this.flashTimer = setTimeout(() => (this.flash = null), 1600);
    await tick();
    this.reveal.get(group.name)?.(current);
    await tick();
    const el = document.querySelector<HTMLElement>(
      `[data-group="${CSS.escape(group.name)}"] [data-member="${CSS.escape(current)}"]`,
    );
    if (el) el.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    else store.notify('info', `未找到当前节点「${current}」`);
  }
}
