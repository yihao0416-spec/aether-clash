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

export interface CheckOptions {
  silent?: boolean;
  allowStartupPrompt?: boolean;
}

/**
 * Coalesces concurrent async triggers onto one in-flight execution so a manual
 * click during a silent startup check waits for the real result instead of
 * cancelling it or returning a stale intermediate status.
 */
export class SingleFlight<T> {
  private current: Promise<T> | null = null;
  private options = { silent: true, allowStartupPrompt: false };

  get inFlight(): boolean {
    return this.current !== null;
  }

  run(factory: (options: Required<CheckOptions>) => Promise<T>, opts: CheckOptions = {}): Promise<T> {
    // A manual click joining an automatic check must see its success or error.
    if (this.current) {
      this.options.silent &&= !!opts.silent;
      this.options.allowStartupPrompt ||= !!opts.allowStartupPrompt;
      return this.current;
    }
    this.options = { silent: !!opts.silent, allowStartupPrompt: !!opts.allowStartupPrompt };
    const p = factory(this.options).finally(() => {
      if (this.current === p) this.current = null;
    });
    this.current = p;
    return p;
  }
}

/** Schedule the next check after completion, unless the owner stopped this loop. */
export function scheduleChecks(delay: number, enabled: () => boolean, check: () => Promise<void>) {
  if (!enabled()) return null;
  let stopped = false;
  const tick = async () => {
    if (stopped || !enabled()) return;
    await check();
    if (!stopped && enabled()) timer = setTimeout(tick, 3_600_000);
  };
  let timer = setTimeout(tick, delay);
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}
