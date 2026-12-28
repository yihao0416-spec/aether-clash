// Pure state helpers for app/kernel update checks (tested without Svelte/Tauri).

export function shouldPollAppUpdateStatus(status: string | null | undefined): boolean {
  return status === 'downloading' || status === 'checking';
}

export function failedCheckSnapshot<T extends { status: string; error: string; message: string }>(
  prev: T | null,
  errorMsg: string,
  silent: boolean,
): T | null {
  if (!prev) return null;
  if (silent) {
    return prev.status === 'checking' ? { ...prev, status: 'idle' } : prev;
  }
  return {
    ...prev,
    status: 'error',
    error: errorMsg,
    message: `检查更新失败：${errorMsg}`,
  };
}

/**
 * Coalesces concurrent async triggers onto one in-flight execution so a manual
 * click during a silent startup check waits for the real result instead of
 * cancelling it or returning a stale intermediate status.
 */
export class SingleFlight<T> {
  private current: Promise<T> | null = null;

  get inFlight(): boolean {
    return this.current !== null;
  }

  run(factory: () => Promise<T>): Promise<T> {
    if (this.current) return this.current;
    const p = factory().finally(() => {
      if (this.current === p) this.current = null;
    });
    this.current = p;
    return p;
  }
}
