import { mount } from 'svelte';
import './app.css';

const target = document.getElementById('app');
if (!target) {
  throw new Error('missing #app mount point');
}

// The floating ball is its own window: the Rust side marks the document with
// `window.__AETHER_VIEW__` before any page script runs, so the very same bundle
// mounts the mini shell instead of the main one.
const isFloating =
  (window as unknown as { __AETHER_VIEW__?: string }).__AETHER_VIEW__ === 'floating';
if (isFloating) {
  document.documentElement.classList.add('floating-view');
}

// Each WebView loads only its own shell. The shared store and styles are cached.
const app = isFloating
  ? mount((await import('./views/FloatingBall.svelte')).default, { target })
  : mount((await import('./App.svelte')).default, { target });

export default app;
