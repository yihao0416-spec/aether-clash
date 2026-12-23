import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';
import FloatingBall from './views/FloatingBall.svelte';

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

// Two separate `mount` calls keep the component types distinct (a union of two
// component types does not satisfy `mount`'s generic signature).
const app = isFloating
  ? mount(FloatingBall, { target })
  : mount(App, { target });

export default app;
