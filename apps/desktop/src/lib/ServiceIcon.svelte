<script lang="ts">
  interface Props {
    id: string;
    size?: number;
  }
  let { id, size = 18 }: Props = $props();
</script>

{#if id === 'google'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true">
    <path d="M20 12.2a8 8 0 1 1-2.6-5.9" />
    <path d="M20.5 12h-8.5" />
  </svg>
{:else if id === 'github'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" aria-hidden="true">
    <path d="M12 2a10 10 0 0 0-3.16 19.49c.5.09.68-.22.68-.48v-1.7c-2.78.6-3.37-1.34-3.37-1.34-.45-1.16-1.11-1.47-1.11-1.47-.91-.62.07-.61.07-.61 1 .07 1.53 1.03 1.53 1.03.9 1.53 2.36 1.09 2.94.83.09-.65.35-1.09.63-1.34-2.22-.25-4.56-1.11-4.56-4.95 0-1.09.39-1.99 1.03-2.69-.1-.25-.45-1.27.1-2.65 0 0 .84-.27 2.75 1.03a9.5 9.5 0 0 1 5 0c1.91-1.3 2.75-1.03 2.75-1.03.55 1.38.2 2.4.1 2.65.64.7 1.03 1.6 1.03 2.69 0 3.85-2.34 4.7-4.57 4.94.36.31.68.92.68 1.85v2.75c0 .27.18.58.69.48A10 10 0 0 0 12 2Z" />
  </svg>
{:else if id === 'youtube'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" aria-hidden="true">
    <path d="M21.6 7.2a2.5 2.5 0 0 0-1.8-1.8C18 5 12 5 12 5s-6 0-7.8.4a2.5 2.5 0 0 0-1.8 1.8A26 26 0 0 0 2 12a26 26 0 0 0 .4 4.8 2.5 2.5 0 0 0 1.8 1.8C6 19 12 19 12 19s6 0 7.8-.4a2.5 2.5 0 0 0 1.8-1.8A26 26 0 0 0 22 12a26 26 0 0 0-.4-4.8ZM10 15V9l5.2 3-5.2 3Z" />
  </svg>
{:else if id === 'chatgpt' || id === 'openai'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true">
    <path d="M12 3.5 19.5 7.8v8.4L12 20.5 4.5 16.2V7.8Z" />
    <circle cx="12" cy="12" r="2.6" />
  </svg>
{:else if id === 'claude'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
    <path d="M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4M8.5 3.6l7 16.8M3.6 8.5l16.8 7" />
  </svg>
{:else if id === 'gemini'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" aria-hidden="true">
    <path d="M12 2.5c.8 5.2 4.3 8.7 9.5 9.5-5.2.8-8.7 4.3-9.5 9.5-.8-5.2-4.3-8.7-9.5-9.5 5.2-.8 8.7-4.3 9.5-9.5Z" />
  </svg>
{:else if id === 'netflix'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" aria-hidden="true">
    <path d="M6.5 3h3.2l4.6 11.4V3h3.2v18h-3.2L9.7 9.6V21H6.5V3Z" />
  </svg>
{:else if id === 'disney'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M4.5 9.5C7 6.5 14 5.8 18 8.2c2.8 1.7 2.4 5.8-1 7.6-3.2 1.7-8.7 2.1-11.5.2" />
    <path d="M8.5 9.5v9M17.5 8v3M16 9.5h3" />
  </svg>
{:else if id === 'prime'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <rect x="4" y="6" width="16" height="11" rx="2.5" />
    <path d="M10.2 9.4 14.5 11.5l-4.3 2.1V9.4Z" fill="currentColor" stroke="none" />
    <path d="M6.5 19.5c3.4 1.6 7.6 1.6 11 0" />
  </svg>
{:else if id === 'spotify'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" aria-hidden="true">
    <circle cx="12" cy="12" r="9" />
    <path d="M7.5 9.6c3.2-.9 6.6-.6 9.4.8" />
    <path d="M8.2 12.6c2.6-.7 5.4-.4 7.7.7" />
    <path d="M8.9 15.5c2-.5 4.2-.3 6 .6" />
  </svg>
{:else if id === 'tiktok'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M14 4v11.5a3.5 3.5 0 1 1-3-3.46" />
    <path d="M14 4c.8 2.4 2.8 4 5 4" />
  </svg>
{:else if id === 'discord'}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M8 6.5c2.6-.7 5.4-.7 8 0l2.2 1.2c1.2 3.2 1.3 6.2.4 9.1l-2.8 1.5-1.2-1.8c-1.7.4-3.5.4-5.2 0l-1.2 1.8-2.8-1.5c-.9-2.9-.8-5.9.4-9.1L8 6.5Z" />
    <circle cx="9.6" cy="12.4" r="1.2" fill="currentColor" stroke="none" />
    <circle cx="14.4" cy="12.4" r="1.2" fill="currentColor" stroke="none" />
  </svg>
{:else}
  <svg viewBox="0 0 24 24" width={size} height={size} fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <circle cx="12" cy="12" r="8.5" />
    <path d="M3.5 12h17M12 3.5a13 13 0 0 0 0 17 13 13 0 0 0 0-17" />
  </svg>
{/if}
