<script lang="ts">
  // Custom minimalist dropdown replacing raw native <select>.
  // The menu is portaled to `document.body` and positioned from the trigger's
  // bounding rect so `overflow: hidden` on drawers/tiles never clips it.
  import { tick } from 'svelte';
  import Icon from './Icon.svelte';

  export interface SelectOption {
    value: string;
    label: string;
    meta?: string;
  }

  interface Props {
    value: string;
    options: SelectOption[];
    onchange: (value: string) => void;
    ariaLabel?: string;
    placeholder?: string;
    size?: 'md' | 'sm';
    disabled?: boolean;
    class?: string;
  }

  let {
    value,
    options,
    onchange,
    ariaLabel,
    placeholder = '请选择',
    size = 'md',
    disabled = false,
    class: cls = '',
  }: Props = $props();

  const uid = `aether-select-${Math.random().toString(36).slice(2, 9)}`;
  const menuId = `${uid}-menu`;

  let open = $state(false);
  let activeIndex = $state(-1);
  let triggerEl = $state<HTMLButtonElement | undefined>(undefined);
  let menuEl = $state<HTMLDivElement | undefined>(undefined);
  let menuStyle = $state('');
  let openAbove = $state(false);

  let selectedOption = $derived(options.find((o) => o.value === value) ?? null);
  let displayLabel = $derived(selectedOption?.label ?? placeholder);

  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return {
      destroy() {
        node.remove();
      },
    };
  }

  function updatePosition(measuredWidth?: number): void {
    if (!triggerEl) return;
    const rect = triggerEl.getBoundingClientRect();
    const gap = 6;
    const edgePad = 8;
    const maxW = Math.min(360, window.innerWidth - edgePad * 2);
    const width = Math.min(maxW, Math.max(rect.width, measuredWidth ?? rect.width));
    const left = Math.max(edgePad, Math.min(rect.left, window.innerWidth - width - edgePad));

    const estHeight = Math.min(260, options.length * 36 + 10);
    const spaceBelow = window.innerHeight - rect.bottom - gap;
    const spaceAbove = rect.top - gap;
    const flip = spaceBelow < estHeight && spaceAbove > spaceBelow;
    openAbove = flip;

    const avail = flip ? spaceAbove : spaceBelow;
    const maxHeight = Math.max(120, Math.min(260, avail - edgePad));

    if (flip) {
      const bottom = window.innerHeight - rect.top + gap;
      menuStyle = `left:${Math.round(left)}px;bottom:${Math.round(bottom)}px;min-width:${Math.round(rect.width)}px;max-width:${Math.round(maxW)}px;max-height:${Math.round(maxHeight)}px;`;
    } else {
      const top = rect.bottom + gap;
      menuStyle = `left:${Math.round(left)}px;top:${Math.round(top)}px;min-width:${Math.round(rect.width)}px;max-width:${Math.round(maxW)}px;max-height:${Math.round(maxHeight)}px;`;
    }
  }

  function scrollActiveIntoView(): void {
    if (!menuEl || activeIndex < 0) return;
    const el = menuEl.querySelector<HTMLElement>(`[data-idx="${activeIndex}"]`);
    el?.scrollIntoView({ block: 'nearest' });
  }

  async function openMenu(): Promise<void> {
    if (disabled || !options.length) return;
    const currentIdx = options.findIndex((o) => o.value === value);
    activeIndex = currentIdx >= 0 ? currentIdx : 0;
    updatePosition();
    open = true;
    await tick();
    const measuredW = menuEl?.getBoundingClientRect().width;
    if (measuredW) updatePosition(measuredW);
    scrollActiveIntoView();
  }

  function closeMenu(returnFocus = false): void {
    if (!open) return;
    open = false;
    activeIndex = -1;
    if (returnFocus) triggerEl?.focus({ preventScroll: true });
  }

  function toggleMenu(): void {
    if (open) closeMenu(false);
    else void openMenu();
  }

  function choose(opt: SelectOption): void {
    if (opt.value !== value) onchange(opt.value);
    closeMenu(true);
  }

  function onTriggerKeydown(e: KeyboardEvent): void {
    if (disabled) return;
    if (!open && (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      void openMenu();
    }
  }

  $effect(() => {
    if (!open) return;

    function onPointerDown(e: PointerEvent): void {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerEl?.contains(target) || menuEl?.contains(target)) return;
      closeMenu(false);
    }

    function onKeydown(e: KeyboardEvent): void {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        closeMenu(true);
        return;
      }
      if (e.key === 'Tab') {
        closeMenu(false);
        return;
      }
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        if (!options.length) return;
        activeIndex = (activeIndex + 1) % options.length;
        scrollActiveIntoView();
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        if (!options.length) return;
        activeIndex = (activeIndex - 1 + options.length) % options.length;
        scrollActiveIntoView();
        return;
      }
      if (e.key === 'Home') {
        e.preventDefault();
        if (!options.length) return;
        activeIndex = 0;
        scrollActiveIntoView();
        return;
      }
      if (e.key === 'End') {
        e.preventDefault();
        if (!options.length) return;
        activeIndex = options.length - 1;
        scrollActiveIntoView();
        return;
      }
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        const opt = options[activeIndex];
        if (opt) choose(opt);
        else closeMenu(true);
      }
    }

    function onScroll(e: Event): void {
      if (menuEl && e.target instanceof Node && menuEl.contains(e.target)) return;
      closeMenu(false);
    }

    function onResize(): void {
      closeMenu(false);
    }

    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('keydown', onKeydown, true);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', onResize);

    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('keydown', onKeydown, true);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onResize);
    };
  });
</script>

<div class="select-wrap {size} {cls}">
  <button
    bind:this={triggerEl}
    type="button"
    role="combobox"
    class="select-trigger"
    class:open
    class:placeholder={!selectedOption}
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-controls={open ? menuId : undefined}
    aria-label={ariaLabel}
    {disabled}
    onclick={toggleMenu}
    onkeydown={onTriggerKeydown}
  >
    <span class="select-label ellipsis">{displayLabel}</span>
    <span class="select-chev" class:open>
      <Icon name="chevron" size={size === 'sm' ? 13 : 14} />
    </span>
  </button>

  {#if open}
    <div
      bind:this={menuEl}
      id={menuId}
      use:portal
      class="select-menu scroll"
      class:above={openAbove}
      role="listbox"
      aria-label={ariaLabel}
      style={menuStyle}
    >
      {#each options as opt, i (opt.value)}
        {@const selected = opt.value === value}
        {@const active = i === activeIndex}
        <button
          type="button"
          role="option"
          data-idx={i}
          class="select-opt"
          class:selected
          class:active
          aria-selected={selected}
          onmouseenter={() => (activeIndex = i)}
          onclick={() => choose(opt)}
        >
          <span class="select-opt-label ellipsis">{opt.label}</span>
          {#if opt.meta}
            <span class="select-opt-meta num">{opt.meta}</span>
          {/if}
          {#if selected}
            <span class="select-opt-check"><Icon name="check" size={13} /></span>
          {/if}
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .select-wrap {
    display: block;
    min-width: 0;
    width: 100%;
  }

  .select-trigger {
    width: 100%;
    height: 34px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 10px 0 12px;
    background: var(--card-2);
    border: 1px solid var(--line);
    border-radius: 12px;
    color: var(--text);
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 500;
    text-align: left;
    cursor: pointer;
    transition: background 0.14s ease, border-color 0.14s ease, box-shadow 0.14s ease, transform 0.12s ease;
  }

  .select-trigger:active:not(:disabled) {
    transform: scale(0.985);
  }

  .select-wrap.sm .select-trigger {
    height: 32px;
    padding: 0 10px 0 12px;
    border-radius: 999px;
    font-size: calc(11.5px * var(--ui-scale));
    gap: 6px;
  }

  .select-trigger:hover:not(:disabled) {
    background: var(--card-hover);
    border-color: var(--line-strong);
  }

  .select-trigger.open,
  .select-trigger:focus-visible {
    border-color: var(--primary-ring);
    box-shadow: 0 0 0 3px var(--primary-soft);
    outline: none;
  }

  .select-trigger.placeholder .select-label {
    color: var(--faint);
  }

  .select-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .select-chev {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
    flex: none;
    transition: transform 0.16s cubic-bezier(0.2, 0, 0, 1), color 0.14s ease;
  }

  .select-chev.open {
    transform: rotate(180deg);
    color: var(--primary);
  }

  /* Portaled to document.body: keep top-level selectors so Svelte scopes them
     without requiring `.select-wrap` as an ancestor. */
  .select-menu {
    position: fixed;
    z-index: var(--z-select);
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 5px;
    background: color-mix(in srgb, var(--card) 95%, transparent);
    backdrop-filter: blur(16px) saturate(1.2);
    color: var(--text);
    border: 1px solid var(--line-strong);
    border-radius: 14px;
    box-shadow: var(--shadow);
    overflow-y: auto;
    scrollbar-gutter: stable;
    overscroll-behavior: contain;
    animation: select-in 0.14s var(--ease-spring) both;
  }

  .select-menu.above {
    animation-name: select-in-above;
  }

  .select-opt {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 8px;
    padding: 7px 10px;
    border: none;
    border-radius: var(--radius-xs);
    background: transparent;
    color: var(--text);
    font-size: calc(12.5px * var(--ui-scale));
    font-weight: 500;
    line-height: 1.3;
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
    flex: none;
    transition: background 0.1s ease, color 0.1s ease;
  }

  .select-opt:active:not(:disabled) {
    transform: scale(0.99);
  }

  .select-opt:hover:not(:disabled),
  .select-opt.active:not(:disabled) {
    background: var(--card-2);
    color: var(--text-strong);
    transform: translateX(2px);
  }

  .select-opt.selected,
  .select-opt.selected:hover:not(:disabled),
  .select-opt.selected.active:not(:disabled) {
    background: var(--primary-soft);
    color: var(--primary);
    font-weight: 600;
  }

  .select-opt-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .select-opt-meta {
    flex: none;
    font-size: calc(11px * var(--ui-scale));
    font-weight: 500;
    color: var(--faint);
  }

  .select-opt.selected .select-opt-meta {
    color: color-mix(in srgb, var(--primary) 78%, transparent);
  }

  .select-opt-check {
    display: inline-flex;
    flex: none;
    color: var(--primary);
  }

  @keyframes select-in {
    from {
      opacity: 0;
      transform: translateY(-4px);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }

  @keyframes select-in-above {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }
</style>
